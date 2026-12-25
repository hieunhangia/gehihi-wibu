package com.gehihiservant.android.vlm

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class GemmaGroundingParserTest {

    @Test
    fun buildGroundingPrompt_escapesTargetAndIncludesContext() {
        val prompt = GemmaGroundingParser.buildGroundingPrompt("Say \"Hi\"\nNow", "top bar")
        assertTrue(prompt.contains("box_2d"))
        assertTrue(prompt.contains("Context: top bar."))
        assertTrue(prompt.contains("""{"box_2d": [ymin, xmin, ymax, xmax], "label": "Say \"Hi\"\nNow"}"""))
        assertTrue(prompt.contains("[]"))

        val withoutContext = GemmaGroundingParser.buildGroundingPrompt("Save", null)
        assertTrue(withoutContext.contains("\"Save\""))
        assertTrue(!withoutContext.contains("Context:"))
    }

    @Test
    fun groundingJsonSchema_isValidJsonObject() {
        val schema = JSONObject(GemmaGroundingParser.GROUNDING_JSON_SCHEMA)
        assertEquals("array", schema.getString("type"))
        assertTrue(schema.has("items"))
    }

    @Test
    fun parseGroundingResponse_parsesSingleItemAndMultiItemArrays() {
        val single = GemmaGroundingParser.parseGroundingResponse(
            """[{"box_2d": [100, 200, 300, 600], "label": "Save"}]""",
            target = "Save"
        )
        assertFound(0.4, 0.2, single)

        val multi = """[{"box_2d":[100,200,150,300],"label":"Cancel"},{"box_2d":[500,600,560,750],"label":"Save"}]"""
        assertFound(0.675, 0.53, GemmaGroundingParser.parseGroundingResponse(multi, "Save"))
        assertFound(0.675, 0.53, GemmaGroundingParser.parseGroundingResponse(multi, "sav"))
        assertFound(0.25, 0.125, GemmaGroundingParser.parseGroundingResponse(multi, "Other"))
        assertFound(0.25, 0.125, GemmaGroundingParser.parseGroundingResponse(multi))
    }

    @Test
    fun parseGroundingResponse_parsesBareAndNestedFourNumberArrays() {
        assertFound(0.4, 0.2, GemmaGroundingParser.parseGroundingResponse("[100, 200, 300, 600]"))
        assertFound(0.4, 0.2, GemmaGroundingParser.parseGroundingResponse("[[100, 200, 300, 600]]"))
        assertFound(0.6, 0.4, GemmaGroundingParser.parseGroundingResponse("[0.2, 0.4, 0.6, 0.8]"))
    }

    @Test
    fun parseGroundingResponse_supportsAlternativeBboxKeysAndNestedCoordObjects() {
        for (key in listOf("box_2d", "bbox_2d", "bbox", "bounding_box", "box")) {
            val raw = """{"$key": [400, 100, 600, 300]}"""
            assertFound(0.2, 0.5, GemmaGroundingParser.parseGroundingResponse(raw))
        }

        val nested = """[{"box_2d": {"ymin": 100, "xmin": 200, "ymax": 300, "xmax": 600}}]"""
        assertFound(0.4, 0.2, GemmaGroundingParser.parseGroundingResponse(nested))

        val topLevelCoords = """{"y1": 200, "x1": 400, "y2": 600, "x2": 800}"""
        assertFound(0.6, 0.4, GemmaGroundingParser.parseGroundingResponse(topLevelCoords))
    }

    @Test
    fun parseGroundingResponse_supportsPixelCoordFallbackWhenDimensionsProvided() {
        val raw = """[{"box_2d": [1200, 270, 1400, 810]}]"""
        val withDims = GemmaGroundingParser.parseGroundingResponse(raw, imageWidth = 1080, imageHeight = 2400)
        assertFound(0.5, 1300.0 / 2400.0, withDims)

        assertEquals(
            GroundingParseOutcome.Unparseable,
            GemmaGroundingParser.parseGroundingResponse(raw, imageWidth = 0, imageHeight = 0)
        )
        assertEquals(
            GroundingParseOutcome.Unparseable,
            GemmaGroundingParser.parseGroundingResponse(raw, imageWidth = 1080, imageHeight = 1300)
        )
    }

    @Test
    fun parseGroundingResponse_stripsGemma4ThinkingChannelsAndCodeFences() {
        val gemmaThought = """<|channel>thought
            Looking for the OK button near bottom right.
            <channel|>[{"box_2d": [200, 400, 400, 600], "label": "OK"}]"""
        assertFound(0.5, 0.3, GemmaGroundingParser.parseGroundingResponse(gemmaThought, "OK"))

        val orphanChannel = """some trace<channel|>[{"box_2d": [600, 100, 800, 300]}]"""
        assertFound(0.2, 0.7, GemmaGroundingParser.parseGroundingResponse(orphanChannel))

        val fenced = """
            ```json
            [{"box_2d": [500, 250, 700, 750], "label": "Next"}]
            ```
        """.trimIndent()
        assertFound(0.5, 0.6, GemmaGroundingParser.parseGroundingResponse(fenced, "Next"))
    }

    @Test
    fun parseGroundingResponse_handlesIncidentalEmptyArraySwappedBoxAndProse() {
        val leadingEmpty = """Note: [] is empty, actual result is [{"box_2d": [400, 100, 600, 300]}]."""
        assertFound(0.2, 0.5, GemmaGroundingParser.parseGroundingResponse(leadingEmpty))

        val multiObj = """First note {"meta": "ignored"} then {"box_2d": [400, 100, 600, 300]}."""
        assertFound(0.2, 0.5, GemmaGroundingParser.parseGroundingResponse(multiObj))

        val swapped = """[{"box_2d": [600, 750, 500, 600]}]"""
        assertFound(0.675, 0.55, GemmaGroundingParser.parseGroundingResponse(swapped))

        val prose = """The button is at bbox_2d: [400, 100, 600, 300] on the screen."""
        assertFound(0.2, 0.5, GemmaGroundingParser.parseGroundingResponse(prose))
    }

    @Test
    fun parseGroundingResponse_returnsNotFoundForEmptyArrayOnly() {
        assertEquals(GroundingParseOutcome.NotFound, GemmaGroundingParser.parseGroundingResponse("[]"))
        assertEquals(
            GroundingParseOutcome.NotFound,
            GemmaGroundingParser.parseGroundingResponse("```json\n[]\n```")
        )
        assertEquals(
            GroundingParseOutcome.NotFound,
            GemmaGroundingParser.parseGroundingResponse("<|channel>thought\nnot visible<channel|>[]")
        )
        assertEquals(
            GroundingParseOutcome.NotFound,
            GemmaGroundingParser.parseGroundingResponse("No match found: []", "Save")
        )
    }

    @Test
    fun parseGroundingResponse_returnsUnparseableForLegacyGarbageAndUnclosedThought() {
        assertEquals(GroundingParseOutcome.Unparseable, GemmaGroundingParser.parseGroundingResponse("   "))
        assertEquals(
            GroundingParseOutcome.Unparseable,
            GemmaGroundingParser.parseGroundingResponse("<|channel>thought\nstill thinking")
        )
        assertEquals(
            GroundingParseOutcome.Unparseable,
            GemmaGroundingParser.parseGroundingResponse("I cannot see that element.")
        )
        assertEquals(
            GroundingParseOutcome.Unparseable,
            GemmaGroundingParser.parseGroundingResponse("""{"box_2d":[-10, 0, 100, 100]}""")
        )
        // Legacy formats intentionally removed
        assertEquals(
            GroundingParseOutcome.Unparseable,
            GemmaGroundingParser.parseGroundingResponse("""{"not_found":true}""")
        )
        assertEquals(
            GroundingParseOutcome.Unparseable,
            GemmaGroundingParser.parseGroundingResponse("""{"point":[250, 750]}""")
        )
        assertEquals(
            GroundingParseOutcome.Unparseable,
            GemmaGroundingParser.parseGroundingResponse("""{"x":800,"y":200}""")
        )
    }

    @Test
    fun allRegexPatterns_areAndroidIcuCompatible() {
        val regexFields = GemmaGroundingParser::class.java.declaredFields
            .filter { Regex::class.java.isAssignableFrom(it.type) }
        assertTrue("Expected GemmaGroundingParser to declare Regex fields", regexFields.isNotEmpty())

        for (field in regexFields) {
            field.isAccessible = true
            val regex = field.get(GemmaGroundingParser) as Regex
            assertNoUnescapedIcuMetacharacters(field.name, regex.pattern)
        }
    }

    private fun assertFound(expectedX: Double, expectedY: Double, actual: GroundingParseOutcome) {
        assertTrue("Expected Found($expectedX, $expectedY) but got $actual", actual is GroundingParseOutcome.Found)
        val found = actual as GroundingParseOutcome.Found
        assertEquals(expectedX, found.x, 1e-6)
        assertEquals(expectedY, found.y, 1e-6)
    }

    private fun assertNoUnescapedIcuMetacharacters(name: String, pattern: String) {
        var i = 0
        var inCharClass = false
        while (i < pattern.length) {
            val ch = pattern[i]
            if (ch == '\\') {
                i += 2
                continue
            }
            if (inCharClass) {
                when (ch) {
                    ']' -> inCharClass = false
                    '{', '}' -> throw AssertionError(
                        "Regex '$name' contains unescaped '$ch' inside character class at index $i: $pattern"
                    )
                }
            } else {
                when (ch) {
                    '[' -> inCharClass = true
                    ']' -> throw AssertionError(
                        "Regex '$name' contains unescaped ']' outside character class at index $i: $pattern"
                    )
                    '{' -> {
                        val rest = pattern.substring(i)
                        val quantifier = Regex("""^\{\d+(?:,\d*)?\}""").find(rest)
                            ?: throw AssertionError(
                                "Regex '$name' contains unescaped '{' outside quantifier at index $i: $pattern"
                            )
                        i += quantifier.value.length - 1
                    }
                    '}' -> throw AssertionError(
                        "Regex '$name' contains unescaped '}' outside quantifier at index $i: $pattern"
                    )
                }
            }
            i++
        }
        assertTrue("Regex '$name' has unclosed character class: $pattern", !inCharClass)
    }
}
