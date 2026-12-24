package com.gehihiwibu.android.vlm

import org.json.JSONArray
import org.json.JSONObject

data class GroundedPoint(
    val x: Double,
    val y: Double,
    val rawResponse: String
)

object GemmaGroundingParser {
    private val CODE_FENCE_REGEX = Regex("```(?:json)?\\s*([\\s\\S]*?)\\s*```", RegexOption.IGNORE_CASE)
    private val BOX_2D_PROSE_REGEX = Regex(
        """"?box_2d"?\s*[:=]\s*\[\s*(-?\d+(?:\.\d+)?)\s*,\s*(-?\d+(?:\.\d+)?)\s*,\s*(-?\d+(?:\.\d+)?)\s*,\s*(-?\d+(?:\.\d+)?)\s*]""",
        RegexOption.IGNORE_CASE
    )
    private val BARE_JSON_OBJECT_REGEX = Regex("""\{[\s\S]*}""")

    fun buildGroundingPrompt(target: String, context: String?): String {
        val cleanTarget = target.trim()
        val cleanContext = context?.trim()?.takeIf { it.isNotEmpty() }
        val contextLine = if (cleanContext != null) {
            "Additional context: $cleanContext\n"
        } else {
            ""
        }
        return "Locate the UI element described as: \"$cleanTarget\".\n" +
            contextLine +
            "Respond with ONLY a JSON object using 0..1000 normalized coordinates in the format " +
            """{"box_2d":[ymin,xmin,ymax,xmax]}""" +
            ". If the element is not visible on screen, respond with ONLY " +
            """{"not_found":true}""" +
            "."
    }

    fun parseGroundingResponse(raw: String): GroundedPoint? {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return null

        val unwrapped = stripCodeFence(trimmed)
        val jsonCandidates = buildList {
            add(unwrapped)
            val embedded = BARE_JSON_OBJECT_REGEX.find(unwrapped)?.value
            if (embedded != null && embedded != unwrapped) {
                add(embedded)
            }
        }

        for (candidate in jsonCandidates) {
            val obj = runCatching { JSONObject(candidate) }.getOrNull() ?: continue
            if (obj.optBoolean("not_found", false)) {
                return null
            }

            if (obj.has("box_2d") && !obj.isNull("box_2d")) {
                val arr = obj.optJSONArray("box_2d")
                val pt = parseBox2dArray(arr, raw)
                if (pt != null) return pt
            }

            if (obj.has("point") && !obj.isNull("point")) {
                val arr = obj.optJSONArray("point")
                val pt = parsePointArray(arr, raw)
                if (pt != null) return pt
            }

            if (obj.has("x") && obj.has("y") && !obj.isNull("x") && !obj.isNull("y")) {
                val x = readFiniteNumber(obj.opt("x"))
                val y = readFiniteNumber(obj.opt("y"))
                if (x != null && y != null) {
                    val normalized = normalizePair(x, y)
                    if (normalized != null) {
                        return GroundedPoint(normalized.first, normalized.second, raw)
                    }
                }
            }
        }

        val match = BOX_2D_PROSE_REGEX.find(unwrapped) ?: return null
        val values = (1..4).map { idx -> match.groupValues[idx].toDoubleOrNull() }
        if (values.any { it == null || !it.isFinite() }) return null
        val nums = values.filterNotNull()
        val normalized = normalizeFour(nums[0], nums[1], nums[2], nums[3]) ?: return null
        return centerOfBox(normalized, raw)
    }

    private fun stripCodeFence(text: String): String {
        val match = CODE_FENCE_REGEX.find(text)
        return match?.groupValues?.get(1)?.trim()?.takeIf { it.isNotEmpty() } ?: text
    }

    private fun parseBox2dArray(arr: JSONArray?, raw: String): GroundedPoint? {
        if (arr == null || arr.length() != 4) return null
        val nums = DoubleArray(4)
        for (i in 0 until 4) {
            val v = readFiniteNumber(arr.opt(i)) ?: return null
            nums[i] = v
        }
        val normalized = normalizeFour(nums[0], nums[1], nums[2], nums[3]) ?: return null
        return centerOfBox(normalized, raw)
    }

    private fun parsePointArray(arr: JSONArray?, raw: String): GroundedPoint? {
        if (arr == null || arr.length() != 2) return null
        val y = readFiniteNumber(arr.opt(0)) ?: return null
        val x = readFiniteNumber(arr.opt(1)) ?: return null
        val normalized = normalizePair(x, y) ?: return null
        return GroundedPoint(normalized.first, normalized.second, raw)
    }

    private fun centerOfBox(box: DoubleArray, raw: String): GroundedPoint? {
        val ymin = box[0]
        val xmin = box[1]
        val ymax = box[2]
        val xmax = box[3]
        val x = (xmin + xmax) / 2.0
        val y = (ymin + ymax) / 2.0
        if (!x.isFinite() || !y.isFinite()) return null
        if (x !in 0.0..1.0 || y !in 0.0..1.0) return null
        return GroundedPoint(x = x, y = y, rawResponse = raw)
    }

    private fun normalizeFour(a: Double, b: Double, c: Double, d: Double): DoubleArray? {
        val allUnit = a in 0.0..1.0 && b in 0.0..1.0 && c in 0.0..1.0 && d in 0.0..1.0
        val hasFraction = hasFractionalPart(a) || hasFractionalPart(b) ||
            hasFractionalPart(c) || hasFractionalPart(d)
        return if (allUnit && hasFraction) {
            doubleArrayOf(a, b, c, d)
        } else if (a in 0.0..1000.0 && b in 0.0..1000.0 && c in 0.0..1000.0 && d in 0.0..1000.0) {
            doubleArrayOf(a / 1000.0, b / 1000.0, c / 1000.0, d / 1000.0)
        } else {
            null
        }
    }

    private fun normalizePair(x: Double, y: Double): Pair<Double, Double>? {
        val allUnit = x in 0.0..1.0 && y in 0.0..1.0
        val hasFraction = hasFractionalPart(x) || hasFractionalPart(y)
        return if (allUnit && hasFraction) {
            Pair(x, y)
        } else if (x in 0.0..1000.0 && y in 0.0..1000.0) {
            Pair(x / 1000.0, y / 1000.0)
        } else {
            null
        }
    }

    private fun hasFractionalPart(v: Double): Boolean = v % 1.0 != 0.0

    private fun readFiniteNumber(value: Any?): Double? {
        val num = when (value) {
            is Number -> value.toDouble()
            is String -> value.trim().toDoubleOrNull()
            else -> null
        } ?: return null
        return num.takeIf { it.isFinite() }
    }
}
