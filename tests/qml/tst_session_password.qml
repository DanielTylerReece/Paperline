// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtTest
import Paperline
import Paperline.Bridge
import Paperline.TestSeams

// The password flow of a protected PDF through DocumentSession (Task E10, VIEW-11): the seam installs a library of one
// AES-256 PDF whose password is "open-sesame" (app_core::seams::ENCRYPTED_PDF). The password only ever goes in through
// submitPassword; no property carries it (every property of the session is checked), and a new window asks for it
// again.
TestCase {
    id: testCase
    name: "DocumentSessionPassword"

    property string docId: ""

    // Opens the document in its window; its session once it asks for the password.
    function openLocked(): DocumentSession {
        WindowManager.openDocument(testCase.docId);
        const session = WindowManager.sessionFor(testCase.docId) as DocumentSession;
        verify(session !== null, "the window's session");
        tryCompare(session, "state", "needsPassword", 20000);
        return session;
    }

    // The names of `obj`'s properties whose value holds `secret`: strings as they are, every other value (numbers,
    // the info maps, the layer rows) as JSON. Functions (invokables, signals) are skipped.
    function propertiesHolding(obj: var, secret: string): var {
        const found = [];
        for (const name in obj) {
            const value = obj[name];
            if (typeof value === "function")
                continue;
            const text = typeof value === "string" ? value : JSON.stringify(value);
            if (text !== undefined && text.indexOf(secret) !== -1)
                found.push(name);
        }
        return found;
    }

    // Neither password the test typed is held by any property of the session, nor by its window's title.
    function verifyNoPasswordShown(session: DocumentSession) {
        for (const secret of ["not-it", "open-sesame"]) {
            compare(testCase.propertiesHolding(session, secret), [], "no session property holds " + secret);
            const window = WindowManager.windowFor(testCase.docId);
            verify(window.title.indexOf(secret) === -1, "the window title");
        }
    }

    function test_the_password_check_finds_a_property_that_echoes_it() {
        // The walk reaches the session's properties, and it catches an echo in a string, a map or a list.
        const session = testCase.openLocked();
        for (const name of ["statusText", "messageId", "state", "docInfo", "pageInfo", "layers", "findText"])
            verify(name in session, name);
        compare(testCase.propertiesHolding({
            statusText: "Wrong: open-sesame",
            docInfo: {
                title: "open-sesame"
            },
            layers: [
                {
                    name: "x open-sesame"
                }
            ],
            count: 2,
            other: "fine"
        }, "open-sesame"), ["statusText", "docInfo", "layers"]);
        verify(testCase.propertiesHolding(session, "needsPassword").indexOf("state") !== -1, "a live property");
    }

    function initTestCase() {
        verify(Seams.enabled());
        testCase.docId = Seams.encryptedPdf();
        verify(testCase.docId !== "", "the seam installed the protected PDF");
    }

    function cleanupTestCase() {
        WindowManager.closeAll();
        compare(WindowManager.openCount(), 0);
    }

    function test_a_wrong_password_is_refused_and_the_right_one_opens_it() {
        const session = testCase.openLocked();
        compare(session.messageId, "", "asked, nothing refused yet");
        session.submitPassword("not-it");
        tryCompare(session, "messageId", "passwordRejected", 20000);
        compare(session.state, "needsPassword");
        compare(session.statusText, "That password did not open the document.");
        testCase.verifyNoPasswordShown(session);
        session.submitPassword("open-sesame");
        tryCompare(session, "state", "ready", 20000);
        compare(session.pageCount, 2);
        compare(session.messageId, "");
        compare(session.docInfo["type"], "PDF");
        // The password went in through submitPassword only: no property carries it.
        testCase.verifyNoPasswordShown(session);
    }

    function test_cancel_closes_the_window_and_the_password_is_not_kept() {
        WindowManager.closeAll();
        tryVerify(() => WindowManager.windowFor(testCase.docId) === null, 5000);
        // A new window asks again: the password was for the closed session only.
        const session = testCase.openLocked();
        compare(session.messageId, "");
        // Cancel in the password sheet closes the window.
        session.close();
        tryVerify(() => WindowManager.windowFor(testCase.docId) === null, 5000);
        compare(WindowManager.openCount(), 0);
    }
}
