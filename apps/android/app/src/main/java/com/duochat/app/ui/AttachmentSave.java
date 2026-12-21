package com.duochat.app.ui;

import java.io.IOException;

/** Finish a newly created attachment, or try to remove only that destination on failure. */
final class AttachmentSave {
    @FunctionalInterface
    interface Action {
        void run() throws Exception;
    }

    @FunctionalInterface
    interface Publish {
        boolean run() throws Exception;
    }

    private AttachmentSave() {}

    static void complete(Action write, Publish publish, Action discard) throws Exception {
        try {
            write.run();
            if (!publish.run()) {
                throw new IOException("Attachment could not be published");
            }
        } catch (Exception failure) {
            try {
                discard.run();
            } catch (Exception cleanup) {
                if (failure != cleanup) {
                    failure.addSuppressed(cleanup);
                }
            }
            throw failure;
        }
    }
}
