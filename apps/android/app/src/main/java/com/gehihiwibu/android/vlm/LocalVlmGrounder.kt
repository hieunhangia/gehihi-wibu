package com.gehihiwibu.android.vlm

interface LocalVlmGrounder {
    fun groundScreen(
        target: String,
        context: String?,
        imageBytes: ByteArray,
        mimeType: String,
        width: Int,
        height: Int
    ): GroundedPoint

    fun unload()
}
