package com.gehihiwibu.android.vlm

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class GemmaGroundingParserTest {

    @Test
    fun buildGroundingPrompt_includesTargetAndOptionalContext() {
        val withoutContext = GemmaGroundingParser.buildGroundingPrompt("Save button", null)
        assertTrue(withoutContext.contains("Save button"))
        assertTrue(withoutContext.contains("box_2d"))
        assertTrue(withoutContext.contains("not_found"))

        val withContext = GemmaGroundingParser.buildGroundingPrompt("Search", "top app bar")
        assertTrue(withContext.contains("Search"))
        assertTrue(withContext.contains("top app bar"))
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
}
