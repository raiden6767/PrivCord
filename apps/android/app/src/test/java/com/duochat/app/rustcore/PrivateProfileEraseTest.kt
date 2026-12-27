package com.duochat.app.rustcore

import java.nio.file.Files
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class PrivateProfileEraseTest {
    @get:Rule val files = TemporaryFolder()

    @Test
    fun removesAllPrivateProfileFilesWithoutACatalogOrFollowingLinks() {
        val publicDatabase = files.newFile("privcord.db").apply { writeText("public database fixture") }
        val directory = files.newFolder("private-profiles")
        val profile = "private-v1-" + "1".repeat(64)
        for (suffix in listOf("", "-wal", "-shm", "-journal")) {
            directory.resolve("$profile.db$suffix").writeText("private database fixture")
        }
        directory.resolve("private-v1-${"2".repeat(64)}.db").writeText("second private database fixture")
        Files.createSymbolicLink(directory.resolve("external").toPath(), publicDatabase.toPath())

        assertTrue(erasePrivateProfileDatabases(files.root.toPath()))
        assertFalse(directory.exists())
        assertEquals("public database fixture", publicDatabase.readText())
        assertTrue(erasePrivateProfileDatabases(files.root.toPath()))
    }
}
