// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import QtQml.Models
import Paperline
import Paperline.Style
import Paperline.Bridge

// The document window in view mode (spec §4.4; the approved design, Final Editor tray, rail and focus screens).
// WindowManager (E10) creates one per document with its session. Read-only in M1: tools and edit controls are present
// and disabled with their edit class; viewing, find, links, the view-local layer toggles and export (E15's dialog)
// work. The canvas owns page-prev, page-next, page-first, page-last, fullscreen, copy and leave-mode while it has focus
// (E13), so this file declares no shortcut for them; the find bar's next, previous and close are its own (active while
// it shows).
Window {
    id: window

    required property DocumentSession session

    property string trayMode: "tray"
    property string inspectorMode: "open"
    // Whether the panels are the user's choice (persisted per window, spec §4.1, §4.4.6) rather than the width's
    // defaults, which they follow until then.
    property bool panelsChosen: false
    property var focusReturn: null
    property bool findOpen: false
    property bool overviewOpen: false
    // VIEW-04 pan lock (the header's Fit menu): vertical scrolling only. Per window, off by default, not kept
    // (controller ruling for E14 review I2).
    property bool panLock: false
    // Whether export is connected: E15 connected exportRequested to its dialog (below), so every Export control works.
    // A host that cannot export sets it false: every Export control is then disabled and says why (never a hollow
    // control; controller ruling for E6, carried to this window).
    property bool exportAvailable: true
    // The window's toasts, as the export dialog takes them.
    readonly property alias toastHost: toasts
    // Bumped when a binding changes (the tools' key texts) and when the library changes (the Info tab's details).
    property int keysRevision: 0
    property int libraryRevision: 0
    readonly property var libraryModel: LibraryModel
    readonly property string panelState: window.trayMode === "rail" && window.inspectorMode === "strip" ? "focus" : (window.inspectorMode === "strip" ? "noInspector" : (window.trayMode === "rail" ? "rail" : "default"))
    readonly property bool pdfPage: (window.session.pageInfo.kind ?? "note") !== "note"
    readonly property bool newerFormat: (window.session.docInfo.formatNote ?? "") === "newerFormat"
    readonly property string inkReason: window.newerFormat ? Gates.newerPage : Gates.ink
    readonly property string textReason: window.newerFormat ? Gates.newerPage : (window.pdfPage ? Gates.pdfText : Gates.text)
    readonly property var tools: [
        {
            id: "select",
            icon: "mouse-pointer-2",
            label: qsTr("Select"),
            keys: window.keysRevision >= 0 ? SettingsModel.shortcut("tool-select") : "",
            reason: window.inkReason
        },
        {
            id: "text",
            icon: "type",
            label: qsTr("Text"),
            keys: window.keysRevision >= 0 ? SettingsModel.shortcut("tool-text") : "",
            reason: window.textReason
        },
        {
            id: "draw",
            icon: "pen-line",
            label: qsTr("Draw"),
            keys: window.keysRevision >= 0 ? SettingsModel.shortcut("tool-draw") : "",
            reason: window.inkReason
        },
        {
            id: "eraser",
            icon: "eraser",
            label: qsTr("Eraser"),
            keys: window.keysRevision >= 0 ? SettingsModel.shortcut("tool-eraser") : "",
            reason: window.inkReason
        },
        {
            id: "areaErase",
            icon: "pl-area-erase",
            label: qsTr("Area erase"),
            keys: window.keysRevision >= 0 ? SettingsModel.shortcut("tool-area-erase") : "",
            reason: window.inkReason
        },
        {
            id: "image",
            icon: "image",
            label: qsTr("Insert image"),
            keys: window.keysRevision >= 0 ? SettingsModel.shortcut("insert-image") : "",
            reason: window.newerFormat ? Gates.newerPage : Gates.images
        }
    ]
    // §4.10 document actions that edit: present, and they say why they do nothing yet.
    readonly property var gatedActions: ({
            "tool-select": window.inkReason,
            "tool-text": window.textReason,
            "tool-draw": window.inkReason,
            "tool-eraser": window.inkReason,
            "tool-area-erase": window.inkReason,
            "insert-image": window.newerFormat ? Gates.newerPage : Gates.images,
            "undo": Gates.history,
            "redo": Gates.history,
            "cut": window.inkReason,
            "paste": window.inkReason,
            "paste-plain": window.textReason,
            "delete": window.inkReason,
            "select-all": window.inkReason,
            "bold": window.textReason,
            "italic": window.textReason,
            "style-title": window.textReason,
            "style-subheading": window.textReason,
            "style-subheading2": window.textReason,
            "style-body": window.textReason,
            "style-bullets": window.textReason,
            "style-numbered": window.textReason,
            "style-checkboxes": window.textReason,
            "group": Gates.groups,
            "ungroup": Gates.groups,
            "transcribe": Gates.transcription,
            "search-palette": Gates.search
        })

    // Asks for an export of this document; E15's dialog below answers it.
    signal exportRequested(var docIds, var pages, string format)

    onExportRequested: (docIds, pages, format) => exportDialog.openFor(docIds, pages, format)

    // Spec §4.1: below 1100 px the inspector starts collapsed, below 960 px the tray starts as the slim rail.
    function panelDefaults(width: real): var {
        return {
            tray: width < Theme.trayRailBelow ? "rail" : "tray",
            inspector: width < Theme.inspectorCollapseBelow ? "strip" : "open"
        };
    }

    // The width's defaults, until the user chose the panels.
    function applyDefaults() {
        if (window.panelsChosen)
            return;
        const defaults = window.panelDefaults(window.width);
        window.trayMode = defaults.tray;
        window.inspectorMode = defaults.inspector;
    }

    // An explicit change is persisted per window (spec §4.1, §4.4.6; E10 stores window.<doc>.tray/.inspector).
    function setPanels(tray: string, inspector: string) {
        window.panelsChosen = true;
        window.trayMode = tray;
        window.inspectorMode = inspector;
        window.session.trayState = tray;
        window.session.inspectorState = inspector;
    }

    function toggleTray() {
        window.focusReturn = null;
        window.setPanels(window.trayMode === "tray" ? "rail" : "tray", window.inspectorMode);
    }

    function toggleInspector() {
        window.focusReturn = null;
        window.setPanels(window.trayMode, window.inspectorMode === "open" ? "strip" : "open");
    }

    // §4.4.6 Focus: both collapsed, or Ctrl+Alt+\, which toggles back to the previous state (§20 #30).
    function toggleFocus() {
        if (window.panelState === "focus") {
            const back = window.focusReturn ?? {
                tray: "tray",
                inspector: "open"
            };
            window.focusReturn = null;
            window.setPanels(back.tray, back.inspector);
        } else {
            const before = {
                tray: window.trayMode,
                inspector: window.inspectorMode
            };
            window.setPanels("rail", "strip");
            window.focusReturn = before;
        }
    }

    // Export of `pages` (all when empty) as `format`: opens the export dialog (a toast says why when export is off).
    function openExport(pages: var, format: string) {
        if (!window.exportAvailable) {
            toasts.show(Gates.exportUnavailable, "", false, false);
            return;
        }
        window.exportRequested([window.session.docId], pages, format);
    }

    // Opens the find bar with the keyboard in its field; reopened, it searches its last query again.
    function openFind() {
        const reopened = !window.findOpen;
        window.findOpen = true;
        findBar.focusField();
        if (reopened && findBar.query !== "")
            window.session.find(findBar.query, findBar.pageOnly);
    }

    // The keyboard goes to what is shown in the page area: the overview while it is open, else the page (else, in a
    // state without a page, the window's content), never to a hidden item.
    function focusPageArea() {
        if (window.overviewOpen)
            overview.focusGrid();
        else if (canvas.visible)
            canvas.forceActiveFocus(Qt.OtherFocusReason);
        else
            content.forceActiveFocus(Qt.OtherFocusReason);
    }

    function closeFind() {
        window.findOpen = false;
        window.session.closeFind();
        window.focusPageArea();
    }

    function closeOverview() {
        window.overviewOpen = false;
        window.focusPageArea();
    }

    width: 1100
    height: 800
    minimumWidth: Theme.minWindowWidth
    minimumHeight: Theme.minWindowHeight
    color: Theme.bg
    title: qsTr("Paperline — %1").arg(window.session.title)

    Component.onCompleted: {
        // A window of this document had panels set: they override the defaults (WindowManager restores the window's
        // size after this, so the defaults follow onWidthChanged until then).
        if (window.session.trayState !== "" || window.session.inspectorState !== "") {
            const defaults = window.panelDefaults(window.width);
            window.panelsChosen = true;
            window.trayMode = window.session.trayState !== "" ? window.session.trayState : defaults.tray;
            window.inspectorMode = window.session.inspectorState !== "" ? window.session.inspectorState : defaults.inspector;
        } else {
            window.applyDefaults();
        }
        if (window.session.state === "needsPassword")
            passwordSheet.open();
    }
    onWidthChanged: window.applyDefaults()

    Connections {
        target: window.session

        function onToast(text: string, action: string) {
            toasts.show(text, action, false, false);
        }
        function onPageChanged() {
            pageToast.flash();
        }
        function onStateChanged() {
            if (window.session.state === "needsPassword")
                passwordSheet.open();
            else if (passwordSheet.opened)
                passwordSheet.close();
        }
    }

    Connections {
        target: SettingsModel

        function onShortcutsChanged() {
            window.keysRevision += 1;
        }
    }

    // The library model through an untyped property: qmllint cannot follow its QAbstractListModel base to QObject.
    Connections {
        target: window.libraryModel

        function onModelReset() {
            window.libraryRevision += 1;
        }
        function onDataChanged() {
            window.libraryRevision += 1;
        }
    }

    Item {
        id: content
        anchors.fill: parent

        ColumnLayout {
            anchors.fill: parent
            spacing: 0

            EditorHeader {
                objectName: "editorHeader"
                Layout.fillWidth: true
                title: window.session.title
                parentName: window.session.parentName
                currentPage: window.session.currentPage
                pageCount: window.session.pageCount
                zoomPercent: Math.round(canvas.zoom * 100)
                fitMode: canvas.fitMode
                exportAvailable: window.exportAvailable
                panLock: window.panLock
                onPanLockToggled: on => window.panLock = on
                onBackRequested: WindowManager.showLibrary()
                onZoomInRequested: canvas.zoomIn()
                onZoomOutRequested: canvas.zoomOut()
                onFitRequested: mode => canvas.fit(mode)
                onExportRequested: window.openExport([], "pdf")
            }

            FindBar {
                id: findBar
                objectName: "findBar"
                Layout.fillWidth: true
                visible: window.findOpen
                findCount: window.session.findCount
                findIndex: window.session.findIndex
                scanning: window.session.findScanning
                truncated: window.session.findTruncated
                onSearch: (text, pageOnly) => window.session.find(text, pageOnly)
                onNext: window.session.findNext()
                onPrevious: window.session.findPrev()
                onClosed: window.closeFind()
            }

            RowLayout {
                Layout.fillWidth: true
                Layout.fillHeight: true
                spacing: 0

                // The panels collapse in 160 ms, OutCubic (spec §4.1; instant under reduced motion): each sits in a
                // clipping slot whose width animates, and hides once it reaches 0.
                Item {
                    readonly property bool shown: window.trayMode === "tray"

                    Layout.fillHeight: true
                    Layout.preferredWidth: shown ? Theme.trayWidth : 0
                    visible: Layout.preferredWidth > 0 || shown
                    clip: true
                    Behavior on Layout.preferredWidth {
                        NumberAnimation {
                            duration: Theme.panelMs
                            easing.type: Easing.OutCubic
                        }
                    }

                    ToolTray {
                        objectName: "toolTray"
                        anchors.right: parent.right
                        width: Theme.trayWidth
                        height: parent.height
                        tools: window.tools
                        toolsReason: window.inkReason
                        onCollapseRequested: window.toggleTray()
                    }
                }
                Item {
                    readonly property bool shown: window.trayMode === "rail"

                    Layout.fillHeight: true
                    Layout.preferredWidth: shown ? Theme.slimRailWidth : 0
                    visible: Layout.preferredWidth > 0 || shown
                    clip: true
                    Behavior on Layout.preferredWidth {
                        NumberAnimation {
                            duration: Theme.panelMs
                            easing.type: Easing.OutCubic
                        }
                    }

                    ToolRail {
                        objectName: "toolRail"
                        anchors.right: parent.right
                        width: Theme.slimRailWidth
                        height: parent.height
                        tools: window.tools
                        toolsReason: window.inkReason
                        onExpandRequested: window.toggleTray()
                    }
                }

                ColumnLayout {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    spacing: 0

                    Rectangle {
                        id: desk
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        color: Theme.desk
                        clip: true

                        PageCanvas {
                            id: canvas
                            objectName: "canvas"
                            anchors.fill: parent
                            visible: window.session.state === "ready" && !window.overviewOpen
                            focus: true
                            activeFocusOnTab: true
                            session: window.session
                            panLock: window.panLock
                            highlightColor: Theme.pageHighlight
                            selectionColor: Theme.pageSelection
                            paperInk: Theme.paperInk
                            Accessible.role: Accessible.Graphic
                            Accessible.name: qsTr("Page %1 of %2").arg(window.session.currentPage + 1).arg(window.session.pageCount)
                            // Spec §4.11: the canvas is one image with a text alternative, its page number and typed
                            // text (transcription joins it in M2).
                            Accessible.description: window.session.pageText
                            onLinkHovered: (target, itemRect) => {
                                const p = canvas.mapToItem(content, itemRect.x, itemRect.y);
                                linkPreview.anchorRect = Qt.rect(p.x, p.y, itemRect.width, itemRect.height);
                                linkPreview.target = target;
                            }
                            onVisibleChanged: {
                                if (!canvas.visible)
                                    linkPreview.target = "";
                            }
                        }

                        PageOverview {
                            id: overview
                            objectName: "pageOverview"
                            anchors.fill: parent
                            visible: window.overviewOpen
                            pageCount: window.session.pageCount
                            currentPage: window.session.currentPage
                            exportAvailable: window.exportAvailable
                            // Reading thumbRevision makes a bumped revision re-evaluate every visible thumbnail (CA57).
                            thumbSource: window.session.thumbRevision >= 0 ? (page => window.session.thumbSource(page)) : (page => "")
                            onPageRequested: page => {
                                window.session.goToPage(page);
                                window.closeOverview();
                            }
                            onExportPagesRequested: pages => window.openExport(pages, "pdf")
                            onCloseRequested: window.closeOverview()
                        }

                        Column {
                            // §4.4.7 states other than ready: loading, downloading, EPUB not paginated, errors.
                            objectName: "stateOverlay"
                            anchors.centerIn: parent
                            width: Math.min(parent.width - 48, 480)
                            visible: window.session.state !== "ready" && window.session.state !== "needsPassword"
                            spacing: 12

                            ProgressRing {
                                objectName: "stateRing"
                                anchors.horizontalCenter: parent.horizontalCenter
                                visible: window.session.state === "loading" || window.session.state === "downloading"
                                diameter: 40
                                indeterminate: window.session.state === "loading" || window.session.downloadTotal === 0
                                value: window.session.downloadTotal > 0 ? window.session.downloadDone / window.session.downloadTotal : 0
                                label: stateText.text !== "" ? stateText.text : qsTr("Opening the document")
                            }
                            Text {
                                id: stateText
                                objectName: "stateText"
                                width: parent.width
                                horizontalAlignment: Text.AlignHCenter
                                wrapMode: Text.Wrap
                                textFormat: Text.PlainText
                                font: Theme.serif(20)
                                color: window.session.state === "error" ? Theme.err : Theme.ink2
                                Accessible.role: Accessible.StaticText
                                Accessible.name: text
                                text: {
                                    switch (window.session.state) {
                                    case "downloading":
                                        return qsTr("Downloading %1 of %2 files").arg(window.session.downloadDone).arg(window.session.downloadTotal);
                                    case "epubPending":
                                        {
                                            const who = [window.session.docInfo.title ?? "", window.session.docInfo.authors ?? ""].filter(s => s !== "").join(" · ");
                                            return Gates.session("epubPending") + (who !== "" ? "\n" + who : "");
                                        }
                                    case "error":
                                        return Gates.session(window.session.messageId);
                                    default:
                                        return "";
                                    }
                                }
                            }
                            PlButton {
                                objectName: "retryButton"
                                anchors.horizontalCenter: parent.horizontalCenter
                                // E10: Retry re-runs the open for both (CA57).
                                visible: window.session.state === "error" && (window.session.messageId === "downloadFailed" || window.session.messageId === "keyringLocked")
                                kind: "primary"
                                text: qsTr("Retry")
                                onClicked: window.session.retry()
                            }
                        }

                        Text {
                            objectName: "pageErrorText"
                            anchors.centerIn: parent
                            width: Math.min(parent.width - 48, 480)
                            visible: window.session.state === "ready" && !window.overviewOpen && canvas.pageError !== ""
                            horizontalAlignment: Text.AlignHCenter
                            wrapMode: Text.Wrap
                            text: qsTr("This page could not be rendered: %1").arg(canvas.pageError)
                            textFormat: Text.PlainText
                            font: Theme.body
                            color: Theme.err
                            Accessible.role: Accessible.AlertMessage
                            Accessible.name: text
                        }

                        Text {
                            // E11 `pagePartial`: part of the page is not drawn. Its ink past pl-render's budget
                            // (CA39, `PageInk.over_budget`), its template past the vertex budget, its text cut, an
                            // image past the page's pixel budget or the per-image cap, or an image the canvas cannot
                            // draw (G58: no file or blob here, neither PNG nor JPEG, does not decode). One wording
                            // fits every cause.
                            objectName: "pagePartialText"
                            anchors.top: parent.top
                            anchors.topMargin: 12
                            anchors.horizontalCenter: parent.horizontalCenter
                            width: Math.min(parent.width - 48, 560)
                            visible: window.session.state === "ready" && !window.overviewOpen && canvas.pagePartial
                            horizontalAlignment: Text.AlignHCenter
                            wrapMode: Text.Wrap
                            text: qsTr("Part of this page is not shown")
                            textFormat: Text.PlainText
                            font: Theme.small
                            color: Theme.ink2
                            Accessible.role: Accessible.StaticText
                            Accessible.name: text
                        }

                        Rectangle {
                            // VIEW-03: the transient "Page x of y".
                            id: pageToast
                            objectName: "pageToast"

                            function flash() {
                                pageToast.opacity = 1;
                                hide.restart();
                            }

                            anchors.horizontalCenter: parent.horizontalCenter
                            anchors.bottom: parent.bottom
                            anchors.bottomMargin: 20
                            width: pageToastText.implicitWidth + 24
                            height: 32
                            radius: 16
                            color: Theme.ink
                            opacity: 0
                            visible: opacity > 0
                            Accessible.role: Accessible.StaticText
                            Accessible.name: pageToastText.text
                            Behavior on opacity {
                                NumberAnimation {
                                    duration: Theme.fadeMs
                                }
                            }

                            Text {
                                id: pageToastText
                                objectName: "pageToastText"
                                anchors.centerIn: parent
                                text: qsTr("Page %1 of %2").arg(window.session.currentPage + 1).arg(window.session.pageCount)
                                textFormat: Text.PlainText
                                font: Theme.smallMedium
                                color: Theme.bg
                            }
                            Timer {
                                id: hide
                                interval: 1200
                                onTriggered: pageToast.opacity = 0
                            }
                        }
                    }

                    Filmstrip {
                        objectName: "filmstrip"
                        Layout.fillWidth: true
                        pageCount: window.session.pageCount
                        currentPage: window.session.currentPage
                        exportAvailable: window.exportAvailable
                        // Reading thumbRevision makes a bumped revision re-evaluate every visible thumbnail (CA57).
                        thumbSource: window.session.thumbRevision >= 0 ? (page => window.session.thumbSource(page)) : (page => "")
                        pageKind: window.session.pageInfo.kind ?? "note"
                        templateName: window.session.pageInfo.template ?? ""
                        onPageRequested: page => window.session.goToPage(page)
                        onExportPagesRequested: pages => window.openExport(pages, "pdf")
                        onOverviewRequested: {
                            if (window.overviewOpen) {
                                window.closeOverview();
                            } else {
                                window.overviewOpen = true;
                                overview.focusGrid();
                            }
                        }
                    }
                }

                Item {
                    readonly property bool shown: window.inspectorMode === "open"

                    Layout.fillHeight: true
                    Layout.preferredWidth: shown ? Theme.inspectorWidth : 0
                    visible: Layout.preferredWidth > 0 || shown
                    clip: true
                    Behavior on Layout.preferredWidth {
                        NumberAnimation {
                            duration: Theme.panelMs
                            easing.type: Easing.OutCubic
                        }
                    }

                    EditorInspector {
                        objectName: "editorInspector"
                        width: Theme.inspectorWidth
                        height: parent.height
                        layers: window.session.layers
                        pageInfo: window.session.pageInfo
                        docInfo: window.session.docInfo
                        details: window.libraryRevision >= 0 ? LibraryModel.detailsOf(window.session.docId) : ({})
                        serverLabel: SyncStatus.serverLabel
                        templateHidden: window.session.templateHidden
                        pdfPage: window.pdfPage
                        newerFormat: window.newerFormat
                        exportAvailable: window.exportAvailable
                        onCollapseRequested: window.toggleInspector()
                        onLayerToggled: (index, visible) => window.session.setLayerVisible(index, visible)
                        onTemplateToggled: hidden => window.session.setTemplateHidden(hidden)
                        onExportPageRequested: window.openExport([window.session.currentPage], "pdf")
                    }
                }

                Item {
                    readonly property bool shown: window.inspectorMode === "strip"

                    Layout.fillHeight: true
                    Layout.preferredWidth: shown ? Theme.edgeStripWidth : 0
                    visible: Layout.preferredWidth > 0 || shown
                    clip: true
                    Behavior on Layout.preferredWidth {
                        NumberAnimation {
                            duration: Theme.panelMs
                            easing.type: Easing.OutCubic
                        }
                    }

                    Rectangle {
                        // §4.4.5 "Collapsed inspector: a 14 px edge strip with a centred expand chevron".
                        id: edgeStrip
                        objectName: "inspectorStrip"
                        width: Theme.edgeStripWidth
                        height: parent.height
                        color: Theme.surface
                        activeFocusOnTab: true
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("Expand inspector")
                        Accessible.description: window.keysRevision >= 0 ? SettingsModel.shortcut("toggle-inspector") : ""
                        Accessible.onPressAction: window.toggleInspector()
                        // Its keys are its own while window shortcuts use them too (the find bar's Return; I1).
                        Keys.onShortcutOverride: event => event.accepted = [Qt.Key_Return, Qt.Key_Enter, Qt.Key_Space].includes(event.key)
                        // Expanded from the keyboard, the strip hides: the keyboard goes to the page area.
                        Keys.onSpacePressed: {
                            window.toggleInspector();
                            window.focusPageArea();
                        }
                        Keys.onReturnPressed: {
                            window.toggleInspector();
                            window.focusPageArea();
                        }
                        Keys.onEnterPressed: {
                            window.toggleInspector();
                            window.focusPageArea();
                        }

                        Rectangle {
                            width: 1
                            height: parent.height
                            color: Theme.rule
                        }
                        Icon {
                            anchors.centerIn: parent
                            iconName: "chevron-left"
                            size: 12
                            color: Theme.ink2
                        }
                        PlButton.FocusRing {
                            shown: edgeStrip.activeFocus
                            baseRadius: 0
                        }
                        TapHandler {
                            onTapped: window.toggleInspector()
                        }
                        HoverHandler {
                            cursorShape: Qt.PointingHandCursor
                        }
                    }
                }
            }
        }

        LinkPreview {
            id: linkPreview
            objectName: "linkPreview"
        }

        HoverHandler {
            id: reasonHover
        }

        PlToolTip {
            readonly property string reason: reasonHover.hovered ? Gates.reasonAt(content, reasonHover.point.position.x, reasonHover.point.position.y) : ""

            objectName: "reasonTip"
            x: reasonHover.point.position.x + 12
            y: reasonHover.point.position.y + 18
            visible: reason !== ""
            text: reason
        }

        ToastHost {
            id: toasts
            objectName: "editorToasts"
        }

        PlShortcut {
            action: "toggle-tray"
            host: content
            onActivated: window.toggleTray()
        }
        PlShortcut {
            action: "toggle-inspector"
            host: content
            onActivated: window.toggleInspector()
        }
        PlShortcut {
            action: "toggle-focus"
            host: content
            onActivated: window.toggleFocus()
        }
        PlShortcut {
            action: "find"
            host: content
            onActivated: window.openFind()
        }
        PlShortcut {
            action: "zoom-in"
            host: content
            onActivated: canvas.zoomIn()
        }
        PlShortcut {
            action: "zoom-out"
            host: content
            onActivated: canvas.zoomOut()
        }
        PlShortcut {
            action: "zoom-reset"
            host: content
            onActivated: canvas.zoomReset()
        }
        PlShortcut {
            action: "close"
            host: content
            onActivated: window.session.close()
        }
        PlShortcut {
            action: "export"
            host: content
            onActivated: window.openExport([], "pdf")
        }
        PlShortcut {
            action: "export-rmdoc"
            host: content
            onActivated: window.openExport([], "rmdoc")
        }
        Instantiator {
            model: Object.keys(window.gatedActions)
            delegate: PlShortcut {
                required property string modelData
                action: modelData
                host: content
                onActivated: toasts.show(window.gatedActions[modelData], "", false, false)
            }
        }
    }

    ExportDialog {
        id: exportDialog
        objectName: "exportDialog"
        // Through the window's alias: an id named like the dialog's property would shadow it.
        toasts: window.toastHost
    }

    PasswordSheet {
        id: passwordSheet
        objectName: "passwordSheet"
        documentTitle: window.session.title
        rejected: window.session.messageId === "passwordRejected"
        onSubmitted: password => window.session.submitPassword(password)
        onCancelled: window.session.close()
    }
}
