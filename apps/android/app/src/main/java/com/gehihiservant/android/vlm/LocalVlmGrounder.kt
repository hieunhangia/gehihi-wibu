package com.gehihiservant.android.vlm

sealed interface VlmGroundingResult {
    data class Found(
        val x: Double,
        val y: Double,
        val rawResponse: String
    ) : VlmGroundingResult

    data class NotFound(
        val rawResponse: String
    ) : VlmGroundingResult
}

interface LocalVlmGrounder {
    fun groundScreen(
        target: String,
        context: String?,
        imageBytes: ByteArray,
        mimeType: String,
        width: Int,
        height: Int
    ): VlmGroundingResult

    fun cancelActiveInference()

    fun unload()
}
