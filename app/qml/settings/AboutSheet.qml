// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import Paperline
import Paperline.Style
import Paperline.Bridge

// About (SET-05; M1-OPEN-DECISIONS #11: only in the Settings footer): version, commit and Qt version, the licence, the
// bundled third-party licences (their texts ship with the package, spec §17), and the corresponding-source link that
// AGPL-3.0 §13 asks for.
Sheet {
    id: about

    objectName: "aboutSheet"
    title: qsTr("About Paperline")

    Grid {
        columns: 2
        columnSpacing: 14
        rowSpacing: 6

        Text {
            text: qsTr("Version")
            font: Theme.label
            color: Theme.ink2
        }
        Text {
            objectName: "version"
            text: AppInfo.version
            textFormat: Text.PlainText
            font: Theme.body
            color: Theme.ink
        }
        Text {
            text: qsTr("Commit")
            font: Theme.label
            color: Theme.ink2
        }
        Text {
            objectName: "commit"
            text: AppInfo.commit
            textFormat: Text.PlainText
            font: Theme.body
            color: Theme.ink
        }
        Text {
            text: qsTr("Qt")
            font: Theme.label
            color: Theme.ink2
        }
        Text {
            objectName: "qtVersion"
            text: AppInfo.qtVersion
            textFormat: Text.PlainText
            font: Theme.body
            color: Theme.ink
        }
    }

    Text {
        objectName: "licenceText"
        width: parent.width
        text: qsTr("Paperline is free software: you can redistribute it and/or modify it under the terms of the GNU Affero General Public License, version 3 or later.")
        font: Theme.body
        color: Theme.ink
        wrapMode: Text.Wrap
    }

    Text {
        objectName: "licences"
        width: parent.width
        text: [qsTr("IBM Plex Sans and Source Serif 4: SIL Open Font License 1.1"), qsTr("Lucide icons: ISC License"), qsTr("Qt: GNU Lesser General Public License 3.0"), qsTr("MuPDF: GNU Affero General Public License 3.0")].join("\n")
        textFormat: Text.PlainText
        font: Theme.small
        color: Theme.ink2
        wrapMode: Text.Wrap
        lineHeight: 1.4
    }

    buttons: [
        PlButton {
            objectName: "sourceLink"
            kind: "quiet"
            iconName: "external-link"
            text: qsTr("Source code")
            toolTipText: AppInfo.sourceUrl
            onClicked: Qt.openUrlExternally(AppInfo.sourceUrl)
        },
        PlButton {
            objectName: "closeAbout"
            kind: "primary"
            text: qsTr("Close")
            onClicked: about.close()
        }
    ]
}
