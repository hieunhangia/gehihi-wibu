package com.gehihiwibu.android.vlm

import org.json.JSONArray
import org.json.JSONObject

data class GroundedPoint(
    val x: Double,
    val y: Double,
    val rawResponse: String
)

object GemmaGroundingParser {
    private val THOUGHT_BLOCK_REGEX = Regex(
        """<\|thought\|>[\s\S]*?<thought\|>""",
        RegexOption.IGNORE_CASE
    )
    private val CODE_FENCE_REGEX = Regex("```(?:json)?\\s*([\\s\\S]*?)\\s*```", RegexOption.IGNORE_CASE)
    private val BOX_2D_PROSE_REGEX = Regex(
        """"?box_2d"?\s*[:=]\s*\[\s*(-?\d+(?:\.\d+)?)\s*,\s*(-?\d+(?:\.\d+)?)\s*,\s*(-?\d+(?:\.\d+)?)\s*,\s*(-?\d+(?:\.\d+)?)\s*\]""",
        RegexOption.IGNORE_CASE
    )
    private val POINT_PROSE_REGEX = Regex(
        """"?point"?\s*[:=]\s*\[\s*(-?\d+(?:\.\d+)?)\s*,\s*(-?\d+(?:\.\d+)?)\s*\]""",
        RegexOption.IGNORE_CASE
    )
    private val BARE_JSON_OBJECT_REGEX = Regex("""\{[^\{\}]*\}""")

    fun buildGroundingPrompt(target: String, context: String?): String {
        val cleanTarget = target.trim()
        val cleanContext = context?.trim()?.takeIf { it.isNotEmpty() }
        val contextPart = if (cleanContext != null) " Context: $cleanContext." else ""
        return "What's the bounding box for the \"$cleanTarget\" element in the image?" +
            contextPart +
            " Return ONLY a JSON array like [{\"box_2d\": [ymin, xmin, ymax, xmax], \"label\": \"$cleanTarget\"}] using 0..1000 normalized coordinates, or [] if not visible."
    }

    fun parseGroundingResponse(raw: String, target: String? = null): GroundedPoint? {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return null

        val cleaned = stripThinkingAndChannels(trimmed)
        if (cleaned.isEmpty()) return null

        val unwrapped = stripCodeFence(cleaned)
        if (unwrapped.isEmpty()) return null

        // 1. Parse JSON Array first (whole string or first balanced [...] block)
        val arrayCandidates = buildList {
            if (unwrapped.startsWith("[")) {
                add(unwrapped)
            }
            val balanced = extractFirstBalancedArray(unwrapped)
            if (balanced != null && balanced != unwrapped) {
                add(balanced)
            }
        }

        for (candidate in arrayCandidates) {
            val arr = runCatching { JSONArray(candidate) }.getOrNull() ?: continue
            if (arr.length() == 0) {
                return null
            }
            val parsed = parseCandidatesFromArray(arr, raw)
            if (parsed.isNotEmpty()) {
                return selectBestCandidate(parsed, target)
            }
        }

        // 2. Parse JSON Object next (whole string or iterating non-greedy {...} matches)
        val objectCandidates = buildList {
            if (unwrapped.startsWith("{")) {
                add(unwrapped)
            }
            for (match in BARE_JSON_OBJECT_REGEX.findAll(unwrapped)) {
                val value = match.value
                if (value != unwrapped) {
                    add(value)
                }
            }
        }

        for (candidate in objectCandidates) {
            val obj = runCatching { JSONObject(candidate) }.getOrNull() ?: continue
            if (obj.optBoolean("not_found", false)) {
                return null
            }
            val pt = parsePointFromObject(obj, raw)
            if (pt != null) return pt
        }

        // 3. Fallback prose regexes
        val boxMatch = BOX_2D_PROSE_REGEX.find(unwrapped)
        if (boxMatch != null) {
            val values = (1..4).map { idx -> boxMatch.groupValues[idx].toDoubleOrNull() }
            if (values.all { it != null && it.isFinite() }) {
                val nums = values.filterNotNull()
                val normalized = normalizeFour(nums[0], nums[1], nums[2], nums[3])
                if (normalized != null) {
                    val pt = centerOfBox(normalized, raw)
                    if (pt != null) return pt
                }
            }
        }

        val pointMatch = POINT_PROSE_REGEX.find(unwrapped)
        if (pointMatch != null) {
            val y = pointMatch.groupValues[1].toDoubleOrNull()
            val x = pointMatch.groupValues[2].toDoubleOrNull()
            if (x != null && y != null && x.isFinite() && y.isFinite()) {
                val normalized = normalizePair(x, y)
                if (normalized != null) {
                    return GroundedPoint(normalized.first, normalized.second, raw)
                }
            }
        }

        return null
    }

    private fun stripThinkingAndChannels(text: String): String {
        val withoutThought = THOUGHT_BLOCK_REGEX.replace(text, "").trim()
        val channelIdx = withoutThought.lastIndexOf("<channel|>")
        return if (channelIdx >= 0) {
            withoutThought.substring(channelIdx + "<channel|>".length).trim()
        } else {
            withoutThought
        }
    }

    private fun stripCodeFence(text: String): String {
        val match = CODE_FENCE_REGEX.find(text)
        return match?.groupValues?.get(1)?.trim()?.takeIf { it.isNotEmpty() } ?: text
    }

    private fun extractFirstBalancedArray(text: String): String? {
        val start = text.indexOf('[')
        if (start < 0) return null
        var depth = 0
        var inString = false
        var escape = false
        for (i in start until text.length) {
            val ch = text[i]
            if (inString) {
                if (escape) {
                    escape = false
                } else if (ch == '\\') {
                    escape = true
                } else if (ch == '"') {
                    inString = false
                }
                continue
            }
            when (ch) {
                '"' -> inString = true
                '[' -> depth++
                ']' -> {
                    depth--
                    if (depth == 0) {
                        return text.substring(start, i + 1)
                    }
                }
            }
        }
        return null
    }

    private fun parseCandidatesFromArray(
        arr: JSONArray,
        raw: String
    ): List<Pair<GroundedPoint, String?>> {
        val candidates = mutableListOf<Pair<GroundedPoint, String?>>()
        for (i in 0 until arr.length()) {
            when (val elem = arr.opt(i)) {
                is JSONObject -> {
                    if (elem.optBoolean("not_found", false)) continue
                    val pt = parsePointFromObject(elem, raw) ?: continue
                    val label = elem.optString("label", "").trim().takeIf { it.isNotEmpty() }
                    candidates.add(pt to label)
                }
                is JSONArray -> {
                    val pt = parseBox2dArray(elem, raw) ?: continue
                    candidates.add(pt to null)
                }
            }
        }
        return candidates
    }

    private fun selectBestCandidate(
        candidates: List<Pair<GroundedPoint, String?>>,
        target: String?
    ): GroundedPoint {
        val cleanTarget = target?.trim()?.takeIf { it.isNotEmpty() }
        if (cleanTarget != null && candidates.size > 1) {
            val exact = candidates.firstOrNull { (_, label) ->
                label != null && label.equals(cleanTarget, ignoreCase = true)
            }
            if (exact != null) return exact.first

            val substring = candidates.firstOrNull { (_, label) ->
                label != null && (
                    label.contains(cleanTarget, ignoreCase = true) ||
                        cleanTarget.contains(label, ignoreCase = true)
                    )
            }
            if (substring != null) return substring.first
        }
        return candidates.first().first
    }

    private fun parsePointFromObject(obj: JSONObject, raw: String): GroundedPoint? {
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
        return null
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
        val ymin = minOf(box[0], box[2])
        val ymax = maxOf(box[0], box[2])
        val xmin = minOf(box[1], box[3])
        val xmax = maxOf(box[1], box[3])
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
