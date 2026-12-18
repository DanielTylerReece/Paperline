// SPDX-License-Identifier: AGPL-3.0-or-later
pragma Singleton
import QtCore
import QtQuick

// Paths from the answers of file and folder dialogs, and file URLs for them (E15 fix round 3, U1).
QtObject {
    // The local path of a file URL.
    function local(fileUrl: url): string {
        return decodeURIComponent(fileUrl.toString().replace(/^file:\/\//, ""));
    }

    // The file URL of a local path.
    function url(path: string): url {
        return "file://" + encodeURIComponent(path).replace(/%2F/g, "/");
    }

    // The path a dialog answered (`chosen`) while it showed `folder`. Qt Quick's own save dialog (the one Paperline shows
    // on Plasma) puts its folder in front of whatever was typed into its name field, a full path too: "/home/me/notes"
    // typed in ".../tests" comes back as ".../tests//home/me/notes", and "~/notes" as ".../tests/~/notes". Then the
    // typed path is the answer, a "~" standing for the home folder.
    function chosen(chosen: url, folder: url): string {
        const path = local(chosen);
        const dir = local(folder).replace(/\/+$/, "");
        if (!path.startsWith(dir + "/"))
            return path;
        const typed = path.slice(dir.length + 1);
        if (typed.startsWith("/"))
            return typed;
        if (typed === "~" || typed.startsWith("~/"))
            return local(StandardPaths.writableLocation(StandardPaths.HomeLocation)).replace(/\/+$/, "") + typed.slice(1);
        return path;
    }
}
