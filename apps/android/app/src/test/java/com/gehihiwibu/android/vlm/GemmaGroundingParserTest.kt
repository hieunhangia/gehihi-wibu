package com.gehihiwibu.android.vlm

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class GemmaGroundingParserTest {

    @Test
    fun buildGroundingPrompt_usesNativeGemma4BoundingBoxFormat() {
        val withoutContext = GemmaGroundingParser.buildGroundingPrompt("Save button", null)
        assertTrue(withoutContext.contains("""What's the bounding box for the "Save button" element in the image?"""))
        assertTrue(withoutContext.contains("box_2d"))
        assertTrue(withoutContext.contains(""""label": "Save button""""))
        assertTrue(withoutContext.contains("[]"))

        val withContext = GemmaGroundingParser.buildGroundingPrompt("Search", "top app bar")
        assertTrue(withContext.contains("""What's the bounding box for the "Search" element in the image?"""))
        assertTrue(withContext.contains("Context: top app bar."))
    }

    @Test
    fun parseGroundingResponse_parsesSingleItemJsonArray() {
        val raw = """[{"box_2d": [100, 200, 300, 600], "label": "Save"}]"""
        val pt = GemmaGroundingParser.parseGroundingResponse(raw, "Save")
        assertNotNull(pt)
        assertEquals(0.4, pt!!.x, 1e-6)
        assertEquals(0.2, pt.y, 1e-6)
        assertEquals(raw, pt.rawResponse)
    }

    @Test
    fun parseGroundingResponse_selectsMatchingLabelFromMultiItemArrayOrFirstValid() {
        val raw = """[{"box_2d":[100,200,150,300],"label":"Cancel"},{"box_2d":[500,600,560,750],"label":"Save"}]"""

        val matched = GemmaGroundingParser.parseGroundingResponse(raw, "Save")
        assertNotNull(matched)
        assertEquals(0.675, matched!!.x, 1e-6)
        assertEquals(0.53, matched.y, 1e-6)

        val matchedSubstring = GemmaGroundingParser.parseGroundingResponse(raw, "sav")
        assertNotNull(matchedSubstring)
        assertEquals(0.675, matchedSubstring!!.x, 1e-6)
        assertEquals(0.53, matchedSubstring.y, 1e-6)

        val fallbackFirst = GemmaGroundingParser.parseGroundingResponse(raw, "Other")
        assertNotNull(fallbackFirst)
        assertEquals(0.25, fallbackFirst!!.x, 1e-6)
        assertEquals(0.125, fallbackFirst.y, 1e-6)

        val noTarget = GemmaGroundingParser.parseGroundingResponse(raw)
        assertNotNull(noTarget)
        assertEquals(0.25, noTarget!!.x, 1e-6)
        assertEquals(0.125, noTarget.y, 1e-6)
    }

    @Test
    fun parseGroundingResponse_handlesEmptyArray() {
        assertNull(GemmaGroundingParser.parseGroundingResponse("[]"))
        assertNull(GemmaGroundingParser.parseGroundingResponse("```json\n[]\n```"))
        assertNull(GemmaGroundingParser.parseGroundingResponse("No match found: []", "Save"))
    }

    @Test
    fun parseGroundingResponse_stripsLeakedThoughtAndChannelPrefixes() {
        val withChannel = "thinking trace here<channel|>[{\"box_2d\": [200, 400, 400, 600], \"label\": \"OK\"}]"
        val ptChannel = GemmaGroundingParser.parseGroundingResponse(withChannel, "OK")
        assertNotNull(ptChannel)
        assertEquals(0.5, ptChannel!!.x, 1e-6)
        assertEquals(0.3, ptChannel.y, 1e-6)

        val withThought = "<|thought|>let me inspect the image...<thought|>[{\"box_2d\": [600, 100, 800, 300]}]"
        val ptThought = GemmaGroundingParser.parseGroundingResponse(withThought)
        assertNotNull(ptThought)
        assertEquals(0.2, ptThought!!.x, 1e-6)
        assertEquals(0.7, ptThought.y, 1e-6)
    }

    @Test
    fun parseGroundingResponse_parsesCodeFencedJsonArray() {
        val raw = """
            ```json
            [{"box_2d": [500, 250, 700, 750], "label": "Next"}]
            ```
        """.trimIndent()
        val pt = GemmaGroundingParser.parseGroundingResponse(raw, "Next")
        assertNotNull(pt)
        assertEquals(0.5, pt!!.x, 1e-6)
        assertEquals(0.6, pt.y, 1e-6)
    }

    @Test
    fun parseGroundingResponse_handlesMultiObjectProseAndSwappedBox() {
        val multiObj = """First note {"meta": "ignored"} then result {"box_2d": [400, 100, 600, 300]}."""
        val ptMulti = GemmaGroundingParser.parseGroundingResponse(multiObj)
        assertNotNull(ptMulti)
        assertEquals(0.2, ptMulti!!.x, 1e-6)
        assertEquals(0.5, ptMulti.y, 1e-6)

        val swapped = """[{"box_2d": [600, 750, 500, 600]}]"""
        val ptSwapped = GemmaGroundingParser.parseGroundingResponse(swapped)
        assertNotNull(ptSwapped)
        assertEquals(0.675, ptSwapped!!.x, 1e-6)
        assertEquals(0.55, ptSwapped.y, 1e-6)
    }

    @Test
    fun parseGroundingResponse_parsesPointProseFallback() {
        val raw = """The icon is at "point": [300, 700] near the corner."""
        val pt = GemmaGroundingParser.parseGroundingResponse(raw)
        assertNotNull(pt)
        assertEquals(0.7, pt!!.x, 1e-6)
        assertEquals(0.3, pt.y, 1e-6)
    }

    @Test
    fun parseGroundingResponse_parsesBox2dNormalized1000() {
        val raw = """{"box_2d":[100, 200, 300, 600]}"""
        val pt = GemmaGroundingParser.parseGroundingResponse(raw)
        assertNotNull(pt)
        assertEquals(0.4, pt!!.x, 1e-6)
        assertEquals(0.2, pt.y, 1e-6)
        assertEquals(raw, pt.rawResponse)
    }

    @Test
    fun parseGroundingResponse_parsesBox2dNormalizedUnit() {
        val raw = """{"box_2d":[0.2, 0.4, 0.6, 0.8]}"""
        val pt = GemmaGroundingParser.parseGroundingResponse(raw)
        assertNotNull(pt)
        assertEquals(0.6, pt!!.x, 1e-6)
        assertEquals(0.4, pt.y, 1e-6)
    }

    @Test
    fun parseGroundingResponse_parsesMarkdownFencedJson() {
        val raw = """
            ```json
            {"box_2d": [500, 250, 700, 750]}
            ```
        """.trimIndent()
        val pt = GemmaGroundingParser.parseGroundingResponse(raw)
        assertNotNull(pt)
        assertEquals(0.5, pt!!.x, 1e-6)
        assertEquals(0.6, pt.y, 1e-6)
    }

    @Test
    fun parseGroundingResponse_parsesProseWrappedBox2d() {
        val raw = "The button is located at box_2d: [400, 100, 600, 300] on the screen."
        val pt = GemmaGroundingParser.parseGroundingResponse(raw)
        assertNotNull(pt)
        assertEquals(0.2, pt!!.x, 1e-6)
        assertEquals(0.5, pt.y, 1e-6)
    }

    @Test
    fun parseGroundingResponse_parsesPointAndXyFallbacks() {
        val point1000 = GemmaGroundingParser.parseGroundingResponse("""{"point":[250, 750]}""")
        assertNotNull(point1000)
        assertEquals(0.75, point1000!!.x, 1e-6)
        assertEquals(0.25, point1000.y, 1e-6)

        val pointUnit = GemmaGroundingParser.parseGroundingResponse("""{"point":[0.25, 0.75]}""")
        assertNotNull(pointUnit)
        assertEquals(0.75, pointUnit!!.x, 1e-6)
        assertEquals(0.25, pointUnit.y, 1e-6)

        val xy1000 = GemmaGroundingParser.parseGroundingResponse("""{"x":800,"y":200}""")
        assertNotNull(xy1000)
        assertEquals(0.8, xy1000!!.x, 1e-6)
        assertEquals(0.2, xy1000.y, 1e-6)

        val xyUnit = GemmaGroundingParser.parseGroundingResponse("""{"x":0.3,"y":0.7}""")
        assertNotNull(xyUnit)
        assertEquals(0.3, xyUnit!!.x, 1e-6)
        assertEquals(0.7, xyUnit.y, 1e-6)
    }

    @Test
    fun parseGroundingResponse_returnsNullForNotFoundOutOfRangeAndGarbage() {
        assertNull(GemmaGroundingParser.parseGroundingResponse("""{"not_found":true}"""))
        assertNull(GemmaGroundingParser.parseGroundingResponse("""```json{"not_found": true}```"""))
        assertNull(GemmaGroundingParser.parseGroundingResponse("""{"box_2d":[0, 0, 1200, 500]}"""))
        assertNull(GemmaGroundingParser.parseGroundingResponse("""{"box_2d":[-10, 0, 100, 100]}"""))
        assertNull(GemmaGroundingParser.parseGroundingResponse("""{"x":1500,"y":500}"""))
        assertNull(GemmaGroundingParser.parseGroundingResponse("I cannot see that element."))
        assertNull(GemmaGroundingParser.parseGroundingResponse("   "))
    }

    @Test
    fun allRegexPatterns_areAndroidIcuCompatible() {
        val regexFields = GemmaGroundingParser::class.java.declaredFields
            .filter { Regex::class.java.isAssignableFrom(it.type) }
        assertTrue("Expected GemmaGroundingParser to declare Regex fields", regexFields.isNotEmpty())

        for (field in regexFields) {
            field.isAccessible = true
            val regex = field.get(GemmaGroundingParser) as Regex
            val pattern = regex.pattern
            assertNoUnescapedIcuMetacharacters(field.name, pattern)
        }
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
