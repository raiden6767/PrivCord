package com.duochat.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File
import java.nio.file.Files

class CameraCaptureTest {
    @get:Rule val cache = TemporaryFolder()

    @Test fun acceptsARecordedCaptureInTheCameraDirectory() {
        val camera = cache.newFolder("camera")
        val capture = File.createTempFile("photo-", ".jpg", camera)

        assertEquals(capture.canonicalFile, checkedCameraCapture(cache.root, capture))
    }

    @Test fun rejectsFilesOutsideTheCameraDirectory() {
        val camera = cache.newFolder("camera")
        val other = cache.newFolder("camera-other")
        val privateFile = cache.newFile("private.jpg")

        assertNull(checkedCameraCapture(cache.root, File(camera, "../${privateFile.name}")))
        assertNull(checkedCameraCapture(cache.root, File.createTempFile("photo-", ".jpg", other)))
    }

    @Test fun rejectsLinksToOtherFiles() {
        val camera = cache.newFolder("camera")
        val otherCapture = File.createTempFile("photo-", ".jpg", camera)
        val privateFile = cache.newFile("private.jpg")
        val outsideLink = Files.createSymbolicLink(File(camera, "outside.jpg").toPath(), privateFile.toPath())
        val insideLink = Files.createSymbolicLink(File(camera, "inside.jpg").toPath(), otherCapture.toPath())

        assertNull(checkedCameraCapture(cache.root, outsideLink.toFile()))
        assertNull(checkedCameraCapture(cache.root, insideLink.toFile()))
    }
}
