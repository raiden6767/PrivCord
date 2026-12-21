package com.duochat.app.ui;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertSame;
import static org.junit.Assert.assertThrows;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import org.junit.Rule;
import org.junit.Test;
import org.junit.rules.TemporaryFolder;

public class AttachmentSaveTest {
    @Rule public TemporaryFolder files = new TemporaryFolder();

    @Test public void unconfirmedPublicationIsAFailureAndDiscardsThePendingFile() throws Exception {
        Path destination = files.newFile().toPath();
        List<String> calls = new ArrayList<>();

        assertThrows(IOException.class, () -> AttachmentSave.complete(
                () -> { Files.writeString(destination, "attachment"); calls.add("write"); },
                () -> { calls.add("publish"); return false; },
                () -> { Files.delete(destination); calls.add("discard"); }));

        assertEquals(List.of("write", "publish", "discard"), calls);
        assertFalse(Files.exists(destination));
    }

    @Test public void failedWriteDiscardsOnlyTheNewIncompleteDestination() throws Exception {
        Path destination = files.newFile().toPath();
        Path existing = files.newFile().toPath();
        Files.writeString(existing, "existing");
        IOException failure = new IOException("provider ran out of space");

        assertSame(failure, assertThrows(IOException.class, () -> AttachmentSave.complete(
                () -> { Files.writeString(destination, "partial"); throw failure; },
                () -> { throw new AssertionError("partial data must not be published"); },
                () -> Files.delete(destination))));

        assertFalse(Files.exists(destination));
        assertEquals("existing", Files.readString(existing));
    }

    @Test public void publishedFileIsKept() throws Exception {
        Path destination = files.newFile().toPath();

        AttachmentSave.complete(
                () -> Files.writeString(destination, "attachment"),
                () -> Files.readString(destination).equals("attachment"),
                () -> { throw new AssertionError("successful output must not be discarded"); });

        assertEquals("attachment", Files.readString(destination));
    }

    @Test public void failedCleanupDoesNotMaskTheSaveError() {
        IOException write = new IOException("write failed");
        IOException discard = new IOException("delete failed");
        assertSame(write, assertThrows(IOException.class, () -> AttachmentSave.complete(
                () -> { throw write; }, () -> true, () -> { throw discard; })));
        assertSame(discard, write.getSuppressed()[0]);
    }
}
