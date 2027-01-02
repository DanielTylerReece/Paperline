// SPDX-License-Identifier: AGPL-3.0-or-later
pragma Singleton
import QtQuick
import Paperline.Bridge

// Why a control is present but disabled in M1 (spec §3: a write requirement whose edit class is not enabled keeps its
// control, disabled, with an explanation; §4.3 "Edit class disabled"; §4.4.7). Screens set disabledReason from here,
// so one text serves every place, and drive their reason tooltip with reasonAt (Task E2).
QtObject {
    // Spec §4.3, verbatim.
    readonly property string library: qsTr("Library changes are disabled until validated with a tablet (§7.4)")
    // Editor tools name their edit class (spec §4.4.7, §7.3); plan wording in the same pattern (OD-E2-1).
    readonly property string ink: qsTr("Drawing and selection are disabled until the ink edit class is validated with a tablet (§7.4)")
    readonly property string text: qsTr("Typed text is disabled until the text edit class is validated with a tablet (§7.4)")
    readonly property string pages: qsTr("Page changes are disabled until the pages edit class is validated with a tablet (§7.4)")
    readonly property string layers: qsTr("Layer changes are disabled until the layers edit class is validated with a tablet (§7.4)")
    readonly property string images: qsTr("Inserting images is disabled until the images edit class is validated with a tablet (§7.4)")
    readonly property string groups: qsTr("Grouping is disabled until the groups edit class is validated with a tablet (§7.4)")
    readonly property string history: qsTr("Undo and redo arrive with editing, once an edit class is validated with a tablet (§7.4)")
    // Spec §4.4.7, verbatim.
    readonly property string newerPage: qsTr("This page was written by newer tablet software")
    readonly property string pdfText: qsTr("Add a note page to type")
    // Later milestones (M1-OPEN-DECISIONS #10; the index's spec deviations).
    readonly property string search: qsTr("Search arrives with transcription and search (M2)")
    readonly property string transcription: qsTr("Transcription arrives with the AI providers (M2)")
    readonly property string proxyRepair: qsTr("Arrives with proxy repair")
    readonly property string writeSchema: qsTr("Used once Paperline writes to the server (M3)")
    // The Settings page-size select (SET-03): stored now, read once Paperline creates notebooks (controller ruling,
    // E8 review M11).
    readonly property string newNotebooks: qsTr("Applies to notebooks you create in Paperline, which is not available yet.")
    // DRAW-06/08: snapping, grid, guides and rulers are view tools of the M4 editor (spec §18.2 M4 row).
    readonly property string layoutTools: qsTr("Snapping, grid, guides and rulers arrive with editing (M4)")
    // The library's Export controls until E15 connects the export dialog (controller ruling, E6 review M8: never a
    // hollow control). Plan wording.
    readonly property string exportUnavailable: qsTr("Export is not available yet.")
    // The Settings list of tablet backups with nothing in the backup folder (spec §11.4, G39).
    readonly property string noBackups: qsTr("No backups yet.")
    // "Now" for relativeDate in ms since the epoch; 0 is the clock. The UI goldens (Task E16) fix it, so "Today" and
    // "Yesterday" do not move with the calendar.
    property real fixedNow: 0

    // Message ids published by the bridge (part 1: E4's notice and pairing tables, E9's device table, E10's session
    // table) as translatable text (SET-02). Screens show these, never the bridge's English, so every visible string
    // is in the catalogue. English matches the Rust tables; "spec" ones are verbatim (part 1 marks them).
    function notice(id: string): string {
        switch (id) {
        case "offline":
            return qsTr("Offline");
        case "serverBusy":
            return qsTr("Server busy, retrying");
        case "rePairNeeded":
            return qsTr("Re-pair needed");
        case "rePairNeededRestart":
            return qsTr("Re-pair needed: the server's signing key changed. If rmfakecloud was restarted without JWT_SECRET_KEY set, every device has to pair again.");
        case "tlsUntrusted":
            return qsTr("The server's certificate is not trusted");
        case "emptyAccount":
            return qsTr("No documents yet. Has your tablet synced to this server?");
        case "localDataNewer":
            return qsTr("This library was written by a newer Paperline. Update Paperline to open it.");
        case "keyringLocked":
            return qsTr("Paperline can't read the system keyring (it is locked or not available), so sync is paused. Your library stays available. Unlock the keyring and choose Sync now.");
        case "noKeyring":
            return qsTr("No keyring available: you will be asked again next time");
        case "sync10":
            return qsTr("This account uses sync 1.0, which Paperline does not support. Turn on sync 1.5 for it on the server, then press Sync now.");
        // B6's notices (CA39: E shows them), in SyncNotice declaration order (the snapshot carries one notice; pl-sync
        // engine.rs decides which); texts from E4's table.
        case "cacheNotDeleted":
            return qsTr("The documents of the unpaired account could not be deleted yet");
        case "unpairFailed":
            return qsTr("Unpairing failed: the keyring did not delete the device token");
        case "unpairRecordStuck":
            return qsTr("The record of an unpair could not be cleared from this computer");
        case "localDataUnavailable":
            return qsTr("The library on this computer could not be opened. A library on a network file system (NFS) is not supported.");
        default:
            return "";
        }
    }

    function pairing(id: string): string {
        switch (id) {
        case "probeOk":
            return qsTr("Server answered: rmfakecloud");
        case "probeUnreachable":
            return qsTr("No answer from the server. Check the address and that the server is running.");
        case "probeTls":
            return qsTr("The server's certificate is not trusted");
        case "probeNotRmfakecloud":
            return qsTr("This server did not answer like rmfakecloud.");
        case "plainHttp":
            return qsTr("Tokens and documents travel unencrypted");
        case "codeIncomplete":
            return qsTr("Enter the 8-character code");
        case "codeRejected":
            return qsTr("Code not accepted. Codes expire after 5 minutes and work once");
        case "sync10":
            return qsTr("This account uses sync 1.0, which Paperline does not support. Turn on sync 1.5 for it on the server, then press Sync now.");
        case "noServer":
            return qsTr("Choose a server first.");
        case "pairError":
            return qsTr("Pairing failed. Check the server and try again.");
        // Why "Trust this CA" refused a file (E4, logic::pairing::ca; one certificate per file, so the fingerprint shown
        // is everything that is trusted).
        case "caUnreadable":
            return qsTr("This file could not be read.");
        case "caNotAFile":
            return qsTr("This is not a file. Choose the CA certificate file.");
        case "caTooLarge":
            return qsTr("This file is too large to be a CA certificate.");
        case "caInvalid":
            return qsTr("This file does not hold a PEM certificate.");
        case "caMultiple":
            return qsTr("This file holds more than one certificate or key. Choose a file with the CA certificate alone, so the fingerprint shown is everything that is trusted.");
        case "caNotStored":
            return qsTr("The certificate could not be saved on this computer.");
        default:
            return "";
        }
    }

    function device(id: string, fingerprint: string): string {
        switch (id) {
        case "noAddress":
            return qsTr("Enter the tablet's address or press Discover.");
        case "notFound":
            return qsTr("Wake the tablet and check it is on the same Wi-Fi, or enter its address.");
        case "unreachable":
            return qsTr("The tablet did not answer on port 22.");
        case "confirmHostKey":
            return qsTr("Confirm the tablet's SSH key: %1").arg(fingerprint);
        case "hostKeyChanged":
            return qsTr("The tablet's SSH key changed. This happens after a tablet software update. Confirm the new key: %1").arg(fingerprint);
        case "passwordNeeded":
            return qsTr("Enter the tablet's SSH password.");
        case "authFailed":
            return qsTr("Authentication failed");
        case "incomplete":
            return qsTr("Backup incomplete");
        case "noSpace":
            return qsTr("Not enough free space for the backup.");
        case "mismatch":
            return qsTr("Some files changed during the backup. Leave the tablet idle and back up again.");
        case "backupFailed":
            return qsTr("The backup failed.");
        // Ids fixed by the controller before E9 runs (CA57); E9's message table carries the same texts.
        case "refused":
            return qsTr("The tablet refused a read; Paperline made no change.");
        case "notATablet":
            return qsTr("The device at this address did not identify as a reMarkable tablet.");
        case "discoverNote":
            return qsTr("Discovery scans your local network and asks your configured DNS resolver for the name remarkable; entering the tablet's address skips the lookup.");
        // E9 fix round 1 (controller-sanctioned): keyring failures and a full command queue; E9's table carries the same texts.
        case "keyringLocked":
            return qsTr("Paperline can't read the system keyring (it is locked or not available). Unlock the keyring, then check the tablet again.");
        case "keyringNotChanged":
            return qsTr("Paperline could not change the password in the system keyring. Unlock the keyring and try again.");
        case "busy":
            return qsTr("Paperline is still busy with the tablet. Try again in a moment.");
        case "withdrawalsFull":
            return qsTr("Paperline could not remove the password: the system keyring refused, and too many earlier removals are still waiting. Unlock the keyring and try again.");
        // G29: a removal the settings file does not hold, and one that waits for an earlier key (Remove acts on the
        // confirmed key, so the text names the check, which tries the delete again).
        case "withdrawalNotSaved":
            return qsTr("The system keyring refused to delete the tablet's password, and Paperline could not save the removal in its settings. Until you quit, Paperline does not use the password; after a restart it may use it again. Unlock the keyring, then check the tablet again.");
        case "oldPasswordKept":
            return qsTr("Paperline could not delete the password stored for the tablet's previous SSH key: the system keyring refused. Paperline does not use that password. Unlock the keyring, then check the tablet again.");
        // G46: which kind of file changed during a backup that did not verify; E9's table carries the same texts.
        case "changedDocuments":
            return qsTr("Documents on the tablet changed during the backup.");
        case "changedSearchIndex":
            return qsTr("The tablet's search index changed during the backup. The tablet updates it in the background after it is used.");
        case "changedSettings":
            return qsTr("The tablet's settings changed during the backup.");
        case "changedOther":
            return qsTr("Other files on the tablet changed during the backup.");
        // G39: the backup folder (or part of it) could not be read, so the Settings list may be short.
        case "backupsUnreadable":
            return qsTr("Paperline could not read the backup folder, so backups may be missing from this list.");
        default:
            return "";
        }
    }

    function session(id: string): string {
        switch (id) {
        case "newerFormat":
            return qsTr("Update Paperline to view");
        case "unreadable":
            return qsTr("Unable to view: this document could not be read");
        case "incomplete":
            return qsTr("Incomplete on server");
        case "archived":
            return qsTr("Content not available: this document is archived in the cloud");
        case "downloadFailed":
            return qsTr("Download failed");
        case "epubPending":
            return qsTr("Open this book on your tablet once so it can lay out the pages");
        case "passwordRejected":
            return qsTr("That password did not open the document.");
        // Fixed by the controller before E10 runs (CA57): a download that failed while the keyring cannot be read.
        case "keyringLocked":
            return qsTr("Paperline can't read the system keyring (it is locked or not available), so sync is paused. Your library stays available. Unlock the keyring and choose Sync now.");
        // A window opened with no account (controller ruling, E10 fix round 2).
        case "notPaired":
            return qsTr("Paperline isn't paired with a server yet. Pair it in Settings to open documents.");
        default:
            return "";
        }
    }

    // A page's template as the filmstrip and the Page tab name it: "Blank" without one, "Methods template" for a
    // Methods template reference (`<uuid>:p`, CA24; the tablet's own form, lower case), else the stored name (plain
    // text: it comes from the document).
    function templateLabel(name: string): string {
        if (name === "")
            return qsTr("Blank");
        if (/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}:p$/.test(name))
            return qsTr("Methods template");
        return name;
    }

    // The Layers panel's cue for a page with more ink layers than it lists: E10's `more` row, after the first 64, with
    // the number left out in `count`. Shown as plain text.
    function moreLayers(count: int): string {
        return qsTr("%n more layer(s) not listed", "", count);
    }

    // Dates and sizes as the library and the inspectors show them (the approved design: "Today", "Yesterday", then the
    // locale's short date; sizes in the locale's units).
    function relativeDate(ms: real): string {
        if (!(ms > 0))
            return "";
        const now = new Date(fixedNow > 0 ? fixedNow : Date.now());
        const today = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
        if (ms >= today)
            return qsTr("Today");
        // Calendar arithmetic, not today - 24 h: a day next to a daylight-saving change is 23 or 25 hours long.
        if (ms >= new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1).getTime())
            return qsTr("Yesterday");
        return new Date(ms).toLocaleDateString(Qt.locale(), Locale.ShortFormat);
    }

    function dateTime(ms: real): string {
        return ms > 0 ? new Date(ms).toLocaleString(Qt.locale(), Locale.ShortFormat) : "";
    }

    function dataSize(bytes: real): string {
        return Qt.locale().formattedDataSize(Math.max(0, bytes));
    }

    // A tablet backup's size, or the total of the backups listed (spec §11.4, G39): "at least" when it is a lower bound,
    // which is a size the listing could count only in part (G26 bytesApproximate), and a total over such a size, over a
    // list cut at its bound or over a backup folder read only in part.
    function backupSize(bytes: real, approximate: bool): string {
        return approximate ? qsTr("at least %1").arg(dataSize(bytes)) : dataSize(bytes);
    }

    // A local path as a file URL, each path segment percent-encoded (the backup "Show folder" actions).
    function fileUrl(path: string): string {
        return "file://" + path.split("/").map(part => encodeURIComponent(part)).join("/");
    }

    // Stores the tablet address typed in first run or Settings. Returns "" when it is stored (or was already), else
    // the trimmed address SettingsModel refused (E3's tablet.address rule): the field shows it as invalid until it
    // changes.
    function storeTabletAddress(typed: string): string {
        const address = typed.trim();
        if (address === SettingsModel.tabletAddress)
            return "";
        SettingsModel.set("tablet.address", address);
        // SettingsModel shows an accepted value at once; a refused one leaves the stored address.
        return SettingsModel.tabletAddress === address ? "" : address;
    }

    // A control's disabledReason, or undefined; the parameter is untyped because the property is not on Item.
    function disabledReasonOf(control): var {
        return control.disabledReason;
    }

    // The disabledReason of the deepest disabled item under (x, y) in root's coordinates, or "". A disabled item gets
    // no hover events, so each screen keeps one HoverHandler on its root and asks this on every move.
    function reasonAt(root: Item, x: real, y: real): string {
        let item = root;
        let px = x;
        let py = y;
        let reason = "";
        while (item) {
            const child = item.childAt(px, py);
            if (!child)
                break;
            const p = item.mapToItem(child, px, py);
            px = p.x;
            py = p.y;
            item = child;
            const r = disabledReasonOf(item);
            if (!item.enabled && typeof r === "string" && r !== "")
                reason = r;
        }
        return reason;
    }
}
