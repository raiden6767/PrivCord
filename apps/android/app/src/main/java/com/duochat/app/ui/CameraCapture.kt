package com.duochat.app.ui

import java.io.File
import java.io.IOException

/** Checks a recorded capture before using it. Camera files are direct children of the private cache directory. */
internal fun checkedCameraCapture(cacheDir: File, capture: File): File? = try {
    val cameraDir = File(cacheDir.canonicalFile, "camera")
    val resolved = capture.canonicalFile
    // Reject links to other files as well as paths that leave the camera directory.
    resolved.takeIf { it.parentFile == cameraDir && it == File(cameraDir, capture.name) }
} catch (_: IOException) {
    null
}
