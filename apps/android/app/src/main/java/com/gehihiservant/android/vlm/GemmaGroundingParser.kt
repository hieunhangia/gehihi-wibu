package com.gehihiservant.android.vlm

import org.json.JSONArray
import org.json.JSONObject

sealed interface GroundingParseOutcome {
    data class Found(val x: Double, val y: Double) : GroundingParseOutcome
    data object NotFound : GroundingParseOutcome
    data object Unparseable : GroundingParseOutcome
}

object GemmaGroundingParser {
    const val GROUNDING_JSON_SCHEMA: String =
        """{"type":"array","items":{"type":"object","properties":{"box_2d":{"type":"array","items":{"type":"number"},"minItems":4,"maxItems":4},"label":{"type":"string"}},"required":["box_2d"]}}"""

    private val BBOX_KEYS = listOf("box_2d", "bbox_2d", "bbox", "bounding_box", "box")

    private val THOUGHT_CHANNEL_REGEX = Regex(
        """<\|channel>thought[\s\S]*?<channel\|>""",
        RegexOption.IGNORE_CASE
    )
    private val CODE_FENCE_REGEX = Regex(
        "```(?:json)?\\s*([\\s\\S]*?)\\s*```",
        RegexOption.IGNORE_CASE
    )
    private val BOX_PROSE_REGEX = Regex(
        """"?(?:box_2d|bbox_2d|bbox|bounding_box|box)"?\s*[:=]\s*\[\s*(-?\d+(?:\.\d+)?)\s*,\s*(-?\d+(?:\.\d+)?)\s*,\s*(-?\d+(?:\.\d+)?)\s*,\s*(-?\d+(?:\.\d+)?)\s*\]""",
        RegexOption.IGNORE_CASE
    )

    fun buildGroundingPrompt(target: String, context: String?): String {
        val cleanTarget = target.trim()
        val quotedTarget = JSONObject.quote(cleanTarget)
        val cleanContext = context?.trim()?.takeIf { it.isNotEmpty() }
        val contextPart = if (cleanContext != null) " Context: $cleanContext." else ""
        return "Detect the bounding box for the UI element $quotedTarget in this screenshot.$contextPart " +
            "Return ONLY a JSON array: [{\"box_2d\": [ymin, xmin, ymax, xmax], \"label\": $quotedTarget}] " +
            "with coordinates normalized to 0..1000, or [] if the element is not visible."
    }

    fun parseGroundingResponse(
        raw: String,
        target: String? = null,
        imageWidth: Int = 0,
        imageHeight: Int = 0
    ): GroundingParseOutcome {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return GroundingParseOutcome.Unparseable

        val cleaned = stripThinkingAndChannels(trimmed)
        if (cleaned.isEmpty()) return GroundingParseOutcome.Unparseable

        val unwrapped = stripCodeFence(cleaned)
        if (unwrapped.isEmpty()) return GroundingParseOutcome.Unparseable

        // 1. Scan all balanced top-level JSON arrays (do not abort early on incidental [])
        var sawEmptyArray = false
        val arrayCandidates = buildList {
            if (unwrapped.startsWith("[")) {
                add(unwrapped)
            }
            for (balanced in extractBalancedBlocks(unwrapped, '[', ']')) {
                if (balanced != unwrapped) {
                    add(balanced)
                }
            }
        }

        for (candidate in arrayCandidates) {
            val arr = runCatching { JSONArray(candidate) }.getOrNull() ?: continue
            if (arr.length() == 0) {
                sawEmptyArray = true
                continue
            }
            val directBox = parseBox2dArray(arr, imageWidth, imageHeight)
            if (directBox != null) {
                return directBox
            }
            val parsed = parseCandidatesFromArray(arr, imageWidth, imageHeight)
            if (parsed.isNotEmpty()) {
                return selectBestCandidate(parsed, target)
            }
        }

        // 2. Scan all balanced top-level JSON objects (supports nested coord objects)
        val objectCandidates = buildList {
            if (unwrapped.startsWith("{")) {
                add(unwrapped)
            }
            for (balanced in extractBalancedBlocks(unwrapped, '{', '}')) {
                if (balanced != unwrapped) {
                    add(balanced)
                }
            }
        }

        for (candidate in objectCandidates) {
            val obj = runCatching { JSONObject(candidate) }.getOrNull() ?: continue
            val found = parseBoxFromObject(obj, imageWidth, imageHeight)
            if (found != null) {
                return found
            }
        }

        // 3. Fallback prose regex for box_2d / bbox_2d / bbox / bounding_box / box: [...]
        val boxMatch = BOX_PROSE_REGEX.find(unwrapped)
        if (boxMatch != null) {
            val values = (1..4).map { idx -> boxMatch.groupValues[idx].toDoubleOrNull() }
            if (values.all { it != null && it.isFinite() }) {
                val nums = values.filterNotNull()
                val normalized = normalizeFour(nums[0], nums[1], nums[2], nums[3], imageWidth, imageHeight)
                if (normalized != null) {
                    val found = centerOfBox(normalized)
                    if (found != null) return found
                }
            }
        }

        return if (sawEmptyArray) {
            GroundingParseOutcome.NotFound
        } else {
            GroundingParseOutcome.Unparseable
        }
    }

    private fun stripThinkingAndChannels(text: String): String {
        var result = THOUGHT_CHANNEL_REGEX.replace(text, "").trim()
        val channelEndIdx = result.lastIndexOf("<channel|>")
        if (channelEndIdx >= 0) {
            result = result.substring(channelEndIdx + "<channel|>".length).trim()
        }
        val unclosedThoughtIdx = result.indexOf("<|channel>thought", ignoreCase = true)
        if (unclosedThoughtIdx >= 0) {
            result = result.substring(0, unclosedThoughtIdx).trim()
        }
        return result
    }

    private fun stripCodeFence(text: String): String {
        val match = CODE_FENCE_REGEX.find(text)
        return match?.groupValues?.get(1)?.trim()?.takeIf { it.isNotEmpty() } ?: text
    }

    private fun extractBalancedBlocks(text: String, open: Char, close: Char): List<String> {
        val blocks = mutableListOf<String>()
        var i = 0
        while (i < text.length) {
            if (text[i] != open) {
                i++
                continue
            }
            val start = i
            var depth = 0
            var inString = false
            var escape = false
            var end = -1
            while (i < text.length) {
                val ch = text[i]
                if (inString) {
                    if (escape) {
                        escape = false
                    } else if (ch == '\\') {
                        escape = true
                    } else if (ch == '"') {
                        inString = false
                    }
                } else {
                    when (ch) {
                        '"' -> inString = true
                        open -> depth++
                        close -> {
                            depth--
                            if (depth == 0) {
                                end = i
                                break
                            }
                        }
                    }
                }
                i++
            }
            if (end >= start) {
                blocks.add(text.substring(start, end + 1))
                i = end + 1
            } else {
                // Unclosed delimiter; advance past opening char to avoid infinite loop
                i = start + 1
            }
        }
        return blocks
    }

    private fun parseCandidatesFromArray(
        arr: JSONArray,
        imageWidth: Int,
        imageHeight: Int
    ): List<Pair<GroundingParseOutcome.Found, String?>> {
        val candidates = mutableListOf<Pair<GroundingParseOutcome.Found, String?>>()
        for (i in 0 until arr.length()) {
            when (val elem = arr.opt(i)) {
                is JSONObject -> {
                    val found = parseBoxFromObject(elem, imageWidth, imageHeight) ?: continue
                    val label = elem.optString("label", "").trim().takeIf { it.isNotEmpty() }
                    candidates.add(found to label)
                }
                is JSONArray -> {
                    val found = parseBox2dArray(elem, imageWidth, imageHeight) ?: continue
                    candidates.add(found to null)
                }
            }
        }
        return candidates
    }

    private fun selectBestCandidate(
        candidates: List<Pair<GroundingParseOutcome.Found, String?>>,
        target: String?
    ): GroundingParseOutcome.Found {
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

    private fun parseBoxFromObject(
        obj: JSONObject,
        imageWidth: Int,
        imageHeight: Int
    ): GroundingParseOutcome.Found? {
        for (key in BBOX_KEYS) {
            if (!obj.has(key) || obj.isNull(key)) continue
            when (val value = obj.opt(key)) {
                is JSONArray -> {
                    val found = parseBox2dArray(value, imageWidth, imageHeight)
                    if (found != null) return found
                }
                is JSONObject -> {
                    val found = parseBoxFromCoordObject(value, imageWidth, imageHeight)
                    if (found != null) return found
                }
            }
        }
        return parseBoxFromCoordObject(obj, imageWidth, imageHeight)
    }

    private fun parseBoxFromCoordObject(
        obj: JSONObject,
        imageWidth: Int,
        imageHeight: Int
    ): GroundingParseOutcome.Found? {
        val ymin = readFiniteNumber(obj.opt("ymin")) ?: readFiniteNumber(obj.opt("y1")) ?: return null
        val xmin = readFiniteNumber(obj.opt("xmin")) ?: readFiniteNumber(obj.opt("x1")) ?: return null
        val ymax = readFiniteNumber(obj.opt("ymax")) ?: readFiniteNumber(obj.opt("y2")) ?: return null
        val xmax = readFiniteNumber(obj.opt("xmax")) ?: readFiniteNumber(obj.opt("x2")) ?: return null
        val normalized = normalizeFour(ymin, xmin, ymax, xmax, imageWidth, imageHeight) ?: return null
        return centerOfBox(normalized)
    }

    private fun parseBox2dArray(
        arr: JSONArray,
        imageWidth: Int,
        imageHeight: Int
    ): GroundingParseOutcome.Found? {
        if (arr.length() != 4) return null
        val nums = DoubleArray(4)
        for (i in 0 until 4) {
            val v = readFiniteNumber(arr.opt(i)) ?: return null
            nums[i] = v
        }
        val normalized = normalizeFour(nums[0], nums[1], nums[2], nums[3], imageWidth, imageHeight)
            ?: return null
        return centerOfBox(normalized)
    }

    private fun centerOfBox(box: DoubleArray): GroundingParseOutcome.Found? {
        val ymin = minOf(box[0], box[2])
        val ymax = maxOf(box[0], box[2])
        val xmin = minOf(box[1], box[3])
        val xmax = maxOf(box[1], box[3])
        val x = (xmin + xmax) / 2.0
        val y = (ymin + ymax) / 2.0
        if (!x.isFinite() || !y.isFinite()) return null
        if (x !in 0.0..1.0 || y !in 0.0..1.0) return null
        return GroundingParseOutcome.Found(x = x, y = y)
    }

    private fun normalizeFour(
        ymin: Double,
        xmin: Double,
        ymax: Double,
        xmax: Double,
        imageWidth: Int,
        imageHeight: Int
    ): DoubleArray? {
        if (!ymin.isFinite() || !xmin.isFinite() || !ymax.isFinite() || !xmax.isFinite()) return null
        if (ymin < 0.0 || xmin < 0.0 || ymax < 0.0 || xmax < 0.0) return null

        val allUnit = ymin <= 1.0 && xmin <= 1.0 && ymax <= 1.0 && xmax <= 1.0
        val hasFraction = hasFractionalPart(ymin) || hasFractionalPart(xmin) ||
            hasFractionalPart(ymax) || hasFractionalPart(xmax)
        if (allUnit && hasFraction) {
            return doubleArrayOf(ymin, xmin, ymax, xmax)
        }

        if (ymin <= 1000.0 && xmin <= 1000.0 && ymax <= 1000.0 && xmax <= 1000.0) {
            return doubleArrayOf(ymin / 1000.0, xmin / 1000.0, ymax / 1000.0, xmax / 1000.0)
        }

        if (imageWidth > 0 && imageHeight > 0) {
            val w = imageWidth.toDouble()
            val h = imageHeight.toDouble()
            if (ymin <= h && ymax <= h && xmin <= w && xmax <= w) {
                return doubleArrayOf(ymin / h, xmin / w, ymax / h, xmax / w)
            }
        }
        return null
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
