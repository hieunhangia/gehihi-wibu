package com.gehihiservant.android.accessibility

import java.util.Collections
import java.util.IdentityHashMap

data class UiBoundsData(
    val x: Double,
    val y: Double,
    val width: Double,
    val height: Double
)

data class UiNodeData(
    val id: Int,
    val role: String,
    val text: String?,
    val desc: String?,
    val resourceId: String?,
    val clickable: Boolean,
    val longClickable: Boolean,
    val editable: Boolean,
    val scrollable: Boolean,
    val checkable: Boolean,
    val checked: Boolean?,
    val enabled: Boolean,
    val bounds: UiBoundsData
)

data class UiTreeSnapshotData(
    val snapshotId: Long,
    val packageName: String?,
    val windowCount: Int,
    val totalNodes: Int,
    val truncated: Boolean,
    val nodes: List<UiNodeData>
)

data class ClickNodeResultData(
    val method: String,
    val nodeId: Int?,
    val label: String?,
    val centerX: Double,
    val centerY: Double
)

data class RawUiNode(
    val className: String? = null,
    val packageName: String? = null,
    val text: String? = null,
    val contentDescription: String? = null,
    val viewIdResourceName: String? = null,
    val clickable: Boolean = false,
    val longClickable: Boolean = false,
    val editable: Boolean = false,
    val scrollable: Boolean = false,
    val checkable: Boolean = false,
    val checked: Boolean = false,
    val enabled: Boolean = true,
    val visibleToUser: Boolean = true,
    val left: Int = 0,
    val top: Int = 0,
    val right: Int = 0,
    val bottom: Int = 0,
    val children: List<RawUiNode> = emptyList()
)

object UiTreeExtractor {
    const val MAX_LABEL_LENGTH = 120
    const val DEFAULT_MAX_NODES = 80
    const val MAX_NODES_CAP = 120
    const val MIN_VISIBLE_PX = 2

    fun isOwnOverlayWindow(
        isSystemWindow: Boolean,
        rootPackageName: String?,
        rootViewId: String?,
        appPackageName: String
    ): Boolean =
        rootViewId == "$appPackageName:id/floatingPillRoot" ||
            (isSystemWindow && rootPackageName == appPackageName)

    fun sanitizeLabel(raw: String?, maxLen: Int = MAX_LABEL_LENGTH): String? {
        if (raw == null || maxLen <= 0) return null
        val sb = StringBuilder(raw.length)
        var lastWasSpace = false
        for (ch in raw) {
            when {
                ch == '\u2028' || ch == '\u2029' || ch.isWhitespace() -> {
                    if (!lastWasSpace && sb.isNotEmpty()) {
                        sb.append(' ')
                        lastWasSpace = true
                    }
                }

                ch.isISOControl() -> {
                    // Drop non-whitespace control characters (e.g. NUL, ESC, BEL).
                }

                else -> {
                    sb.append(ch)
                    lastWasSpace = false
                }
            }
        }
        val cleaned = sb.toString().trim()
        if (cleaned.isEmpty()) return null
        return if (cleaned.length <= maxLen) {
            cleaned
        } else {
            cleaned.substring(0, maxLen).trimEnd().takeIf { it.isNotEmpty() }
        }
    }

    fun mapRole(
        className: String?,
        clickable: Boolean,
        editable: Boolean,
        checkable: Boolean,
        scrollable: Boolean
    ): String {
        val simple = className?.substringAfterLast('.')?.trim().orEmpty()
        if (simple.isNotEmpty()) {
            when {
                simple.contains("Switch") || simple.contains("ToggleButton") -> return "switch"
                simple.contains("CheckBox") -> return "checkbox"
                simple.contains("RadioButton") -> return "radio"
                simple.contains("EditText") -> return "edit_text"
                simple.contains("ImageButton") || simple.contains("Button") -> return "button"
                simple.contains("ImageView") -> return "image"
                simple.contains("TextView") -> return "text"
                simple.contains("RecyclerView") ||
                    simple.contains("ListView") ||
                    simple.contains("ScrollView") ||
                    simple.contains("HorizontalScrollView") ||
                    simple.contains("NestedScrollView") ||
                    simple.contains("ViewPager") -> return "scroll_container"
            }
        }
        return when {
            editable -> "edit_text"
            checkable -> "checkbox"
            clickable -> "button"
            scrollable -> "scroll_container"
            else -> "element"
        }
    }

    fun extract(
        windowRoots: List<RawUiNode>,
        screenWidth: Int,
        screenHeight: Int,
        snapshotId: Long,
        query: String? = null,
        maxNodes: Int = DEFAULT_MAX_NODES
    ): UiTreeSnapshotData {
        require(screenWidth > 0 && screenHeight > 0) {
            "screenWidth ($screenWidth) and screenHeight ($screenHeight) must be positive"
        }
        val limit = maxNodes.coerceIn(1, MAX_NODES_CAP)
        val absorbed = Collections.newSetFromMap(IdentityHashMap<RawUiNode, Boolean>())
        val emitted = mutableListOf<UiNodeData>()
        var detectedPackage: String? = windowRoots.firstOrNull()
            ?.packageName
            ?.trim()
            ?.takeIf { it.isNotEmpty() }

        fun isInteractive(node: RawUiNode): Boolean =
            node.clickable || node.longClickable || node.editable || node.checkable

        fun collectMergedLabels(
            node: RawUiNode,
            labels: MutableList<String>,
            seen: MutableSet<String>
        ) {
            for (child in node.children) {
                if (!child.visibleToUser) continue
                if (isInteractive(child)) continue

                val childText = sanitizeLabel(child.text)
                val childDesc = sanitizeLabel(child.contentDescription)
                var absorbedThisChild = false

                if (childText != null) {
                    if (seen.add(childText)) labels.add(childText)
                    absorbedThisChild = true
                }
                if (childDesc != null) {
                    if (seen.add(childDesc)) labels.add(childDesc)
                    absorbedThisChild = true
                }
                if (absorbedThisChild) {
                    absorbed.add(child)
                }
                collectMergedLabels(child, labels, seen)
            }
        }

        fun traverse(node: RawUiNode) {
            if (!node.visibleToUser) return

            if (detectedPackage == null) {
                val pkg = node.packageName?.trim()
                if (!pkg.isNullOrEmpty()) {
                    detectedPackage = pkg
                }
            }

            val cl = node.left.coerceIn(0, screenWidth)
            val ct = node.top.coerceIn(0, screenHeight)
            val cr = node.right.coerceIn(0, screenWidth)
            val cb = node.bottom.coerceIn(0, screenHeight)
            val onScreen = (cr - cl) >= MIN_VISIBLE_PX && (cb - ct) >= MIN_VISIBLE_PX

            val interactive = isInteractive(node)
            var effectiveText = sanitizeLabel(node.text)
            val effectiveDesc = sanitizeLabel(node.contentDescription)

            if (onScreen && interactive && effectiveText == null && effectiveDesc == null) {
                val mergedParts = mutableListOf<String>()
                val seenParts = mutableSetOf<String>()
                collectMergedLabels(node, mergedParts, seenParts)
                if (mergedParts.isNotEmpty()) {
                    effectiveText = sanitizeLabel(mergedParts.joinToString(" - "))
                }
            }

            val wasAbsorbed = absorbed.contains(node)
            val shouldEmit = onScreen && !wasAbsorbed && (
                interactive ||
                    node.scrollable ||
                    effectiveText != null ||
                    effectiveDesc != null
                )

            if (shouldEmit) {
                emitted.add(
                    UiNodeData(
                        id = 0,
                        role = mapRole(
                            className = node.className,
                            clickable = node.clickable,
                            editable = node.editable,
                            checkable = node.checkable,
                            scrollable = node.scrollable
                        ),
                        text = effectiveText,
                        desc = effectiveDesc,
                        resourceId = sanitizeLabel(node.viewIdResourceName),
                        clickable = node.clickable,
                        longClickable = node.longClickable,
                        editable = node.editable,
                        scrollable = node.scrollable,
                        checkable = node.checkable,
                        checked = if (node.checkable) node.checked else null,
                        enabled = node.enabled,
                        bounds = UiBoundsData(
                            x = cl.toDouble() / screenWidth,
                            y = ct.toDouble() / screenHeight,
                            width = (cr - cl).toDouble() / screenWidth,
                            height = (cb - ct).toDouble() / screenHeight
                        )
                    )
                )
            }

            for (child in node.children) {
                traverse(child)
            }
        }

        for (root in windowRoots) {
            traverse(root)
        }

        val normalizedQuery = query?.trim()?.takeIf { it.isNotEmpty() }
        val filtered = if (normalizedQuery == null) {
            emitted
        } else {
            emitted.filter { node ->
                node.text?.contains(normalizedQuery, ignoreCase = true) == true ||
                    node.desc?.contains(normalizedQuery, ignoreCase = true) == true ||
                    node.resourceId?.contains(normalizedQuery, ignoreCase = true) == true
            }
        }

        val totalNodes = filtered.size
        val truncated = totalNodes > limit
        val finalNodes = filtered.take(limit).mapIndexed { index, node ->
            node.copy(id = index + 1)
        }

        return UiTreeSnapshotData(
            snapshotId = snapshotId,
            packageName = detectedPackage,
            windowCount = windowRoots.size,
            totalNodes = totalNodes,
            truncated = truncated,
            nodes = finalNodes
        )
    }

    fun resolveNodeMatch(nodes: List<UiNodeData>, query: String): UiNodeData? {
        val q = query.trim()
        if (q.isEmpty()) return null

        fun isInteractive(n: UiNodeData): Boolean =
            n.clickable || n.longClickable || n.editable || n.checkable

        val resourceSuffix = "/$q"

        // 1. Interactive exact text or desc match
        nodes.firstOrNull { n ->
            isInteractive(n) && (
                n.text?.equals(q, ignoreCase = true) == true ||
                    n.desc?.equals(q, ignoreCase = true) == true
                )
        }?.let { return it }

        // 2. Interactive exact resourceId match or ending with "/$q"
        nodes.firstOrNull { n ->
            isInteractive(n) && n.resourceId != null && (
                n.resourceId.equals(q, ignoreCase = true) ||
                    n.resourceId.endsWith(resourceSuffix, ignoreCase = true)
                )
        }?.let { return it }

        // 3. Interactive text or desc startsWith
        nodes.firstOrNull { n ->
            isInteractive(n) && (
                n.text?.startsWith(q, ignoreCase = true) == true ||
                    n.desc?.startsWith(q, ignoreCase = true) == true
                )
        }?.let { return it }

        // 4. Interactive text, desc, or resourceId contains
        nodes.firstOrNull { n ->
            isInteractive(n) && (
                n.text?.contains(q, ignoreCase = true) == true ||
                    n.desc?.contains(q, ignoreCase = true) == true ||
                    n.resourceId?.contains(q, ignoreCase = true) == true
                )
        }?.let { return it }

        // 5. Non-interactive exact text or desc match
        nodes.firstOrNull { n ->
            !isInteractive(n) && (
                n.text?.equals(q, ignoreCase = true) == true ||
                    n.desc?.equals(q, ignoreCase = true) == true
                )
        }?.let { return it }

        // 6. Non-interactive text, desc, or resourceId contains
        return nodes.firstOrNull { n ->
            !isInteractive(n) && (
                n.text?.contains(q, ignoreCase = true) == true ||
                    n.desc?.contains(q, ignoreCase = true) == true ||
                    n.resourceId?.contains(q, ignoreCase = true) == true
                )
        }
    }
}
