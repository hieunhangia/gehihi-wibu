package com.gehihiservant.android

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class StaticContractGuardsTest {

    private fun resolveAppDir(): File {
        val cwd = File(".").canonicalFile
        if (File(cwd, "src/main/java").isDirectory) {
            return cwd
        }
        val nested = File(cwd, "apps/android/app")
        if (File(nested, "src/main/java").isDirectory) {
            return nested
        }
        throw AssertionError("Unable to locate apps/android/app from working directory: $cwd")
    }

    private fun resolveRepoRoot(appDir: File): File {
        var dir: File? = appDir
        while (dir != null) {
            if (File(dir, "platforms/android-bridge/src/jni_init.rs").isFile) {
                return dir
            }
            dir = dir.parentFile
        }
        throw AssertionError("Unable to locate repo root containing platforms/android-bridge/src/jni_init.rs (appDir=$appDir)")
    }

    @Test
    fun allMainKotlinRegexLiterals_areAndroidIcuCompatible() {
        val appDir = resolveAppDir()
        val mainJavaDir = File(appDir, "src/main/java")
        assertTrue("Missing src/main/java: $mainJavaDir", mainJavaDir.isDirectory)

        val ktFiles = mainJavaDir.walkTopDown()
            .filter { it.isFile && it.extension == "kt" }
            .sortedBy { it.path }
            .toList()
        assertTrue("Expected Kotlin source files under $mainJavaDir", ktFiles.isNotEmpty())

        val callStartRegex = Regex("""\b(?:Regex|Pattern\.compile)\s*\(""")
        val quantifierRegex = Regex("""^\{\d+(?:,\d*)?\}""")
        val errors = mutableListOf<String>()
        var checkedCount = 0

        for (file in ktFiles) {
            val source = file.readText()
            val relPath = file.relativeTo(appDir).path

            for (match in callStartRegex.findAll(source)) {
                val extracted = extractFirstStringLiteral(source, match.range.last + 1) ?: continue
                checkedCount++
                val pattern = extracted.value
                val line = source.substring(0, match.range.first).count { it == '\n' } + 1

                val problem = findIcuSyntaxProblem(pattern, quantifierRegex)
                if (problem != null) {
                    errors.add("$relPath:$line: $problem in pattern: $pattern")
                }
            }
        }

        assertTrue("Expected to scan at least one Regex/Pattern.compile literal", checkedCount > 0)
        assertTrue(
            "Found Android ICU-incompatible regex literal(s):\n${errors.joinToString("\n")}",
            errors.isEmpty()
        )
    }

    @Test
    fun nativeBridgeExternalFunctions_matchRustJniInitExports() {
        val appDir = resolveAppDir()
        val repoRoot = resolveRepoRoot(appDir)

        val nativeBridgeFile = File(appDir, "src/main/java/com/gehihiservant/android/bridge/NativeBridge.kt")
        val jniInitFile = File(repoRoot, "platforms/android-bridge/src/jni_init.rs")
        assertTrue("Missing NativeBridge.kt: $nativeBridgeFile", nativeBridgeFile.isFile)
        assertTrue("Missing jni_init.rs: $jniInitFile", jniInitFile.isFile)

        val ktRegex = Regex("""\bexternal\s+fun\s+(native[A-Za-z0-9_]+)\s*\(""")
        val rsRegex = Regex("""\bfn\s+Java_com_gehihiservant_android_bridge_NativeBridge_(native[A-Za-z0-9_]+)\s*\(""")

        val kotlinFns = ktRegex.findAll(nativeBridgeFile.readText())
            .map { it.groupValues[1] }
            .toSortedSet()
        val rustFns = rsRegex.findAll(jniInitFile.readText())
            .map { it.groupValues[1] }
            .toSortedSet()

        assertEquals(
            "NativeBridge.kt <-> jni_init.rs mismatch. " +
                "Missing in Rust: ${kotlinFns - rustFns}, orphan in Rust: ${rustFns - kotlinFns}",
            kotlinFns,
            rustFns
        )
    }

    private data class ExtractedLiteral(val value: String)

    private fun extractFirstStringLiteral(source: String, startIndex: Int): ExtractedLiteral? {
        var i = startIndex
        while (i < source.length && source[i].isWhitespace()) i++
        if (i >= source.length || source[i] != '"') return null

        if (source.startsWith("\"\"\"", i)) {
            val contentStart = i + 3
            val end = source.indexOf("\"\"\"", contentStart)
            if (end < 0) return null
            var realEnd = end
            while (realEnd + 3 < source.length && source[realEnd + 3] == '"') {
                realEnd++
            }
            return ExtractedLiteral(source.substring(contentStart, realEnd))
        }

        i++
        val out = StringBuilder()
        while (i < source.length) {
            val ch = source[i]
            if (ch == '"') {
                return ExtractedLiteral(out.toString())
            }
            if (ch == '\\' && i + 1 < source.length) {
                val next = source[i + 1]
                when (next) {
                    '\\' -> out.append('\\')
                    '"' -> out.append('"')
                    '\'' -> out.append('\'')
                    'n' -> out.append('\n')
                    'r' -> out.append('\r')
                    't' -> out.append('\t')
                    'b' -> out.append('\b')
                    '$' -> out.append('$')
                    'u' -> {
                        if (i + 5 < source.length) {
                            val hex = source.substring(i + 2, i + 6)
                            val code = hex.toIntOrNull(16)
                            if (code != null) {
                                out.append(code.toChar())
                                i += 6
                                continue
                            }
                        }
                        out.append(next)
                    }
                    else -> out.append(next)
                }
                i += 2
            } else {
                out.append(ch)
                i++
            }
        }
        return null
    }

    private fun findIcuSyntaxProblem(pattern: String, quantifierRegex: Regex): String? {
        var i = 0
        var inCharClass = false
        var charClassJustOpened = false

        while (i < pattern.length) {
            val ch = pattern[i]
            if (ch == '\\') {
                if (i + 1 >= pattern.length) {
                    return "trailing unescaped backslash at index $i"
                }
                i += 2
                charClassJustOpened = false
                continue
            }

            if (inCharClass) {
                if (ch == ']' && !charClassJustOpened) {
                    inCharClass = false
                }
                charClassJustOpened = false
                i++
                continue
            }

            when (ch) {
                '[' -> {
                    inCharClass = true
                    charClassJustOpened = true
                    i++
                    if (i < pattern.length && pattern[i] == '^') {
                        i++
                    }
                }
                ']' -> return "unescaped ']' outside character class at index $i"
                '{' -> {
                    val qMatch = quantifierRegex.find(pattern.substring(i))
                    if (qMatch != null) {
                        i += qMatch.value.length
                    } else {
                        return "unescaped '{' outside valid quantifier at index $i"
                    }
                }
                '}' -> return "unescaped '}' outside valid quantifier at index $i"
                else -> i++
            }
        }

        return if (inCharClass) {
            "unclosed '[' character class"
        } else {
            null
        }
    }
}
