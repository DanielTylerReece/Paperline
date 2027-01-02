// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import Paperline
import Paperline.Style
import Paperline.Bridge

// First-run pairing (spec §4.8; the approved design, Final Pairing screen): a centred card on bg (surface, radius 16,
// at least 420 px high, padding 22/26), a 5-segment progress bar and the "STEP n OF 4" eyebrow from step 2 on. Return
// does the current step's primary action; Escape goes back from the server and code steps (the tablet and paired
// steps come after the pairing and have no Back), or opens the library where the code step offers that. The card stays
// inside the window: its content scrolls when a step needs more height than the window gives, and follows the keyboard
// focus. `finished` leaves first run (Main.qml routes to the library, CR-E7-1).
Item {
    id: root

    property int step: 1
    readonly property int stepIndex: Math.max(0, Math.min(4, root.step - 1))
    readonly property var eyebrows: ["", qsTr("STEP 1 OF 4 · SERVER"), qsTr("STEP 2 OF 4 · PAIR"), qsTr("STEP 3 OF 4 · TABLET · OPTIONAL"), qsTr("DONE")]
    // The shown step's own height: the card grows with it.
    readonly property real stepHeight: [welcome.implicitHeight, server.implicitHeight, code.implicitHeight, tablet.implicitHeight, paired.implicitHeight][root.stepIndex]
    // The bar and the eyebrow above the step, with the spacing after each.
    readonly property real headerHeight: root.step >= 2 ? progress.height + eyebrow.implicitHeight + 2 * content.spacing : 0
    // How far a control's keyboard focus ring reaches beyond it (spec §4.1).
    readonly property int ring: Theme.focusOffset + Theme.focusWidth
    readonly property Item focusItem: root.Window.activeFocusItem

    signal finished

    // The shown step's primary action (Return).
    function acceptStep() {
        switch (root.step) {
        case 1:
            welcome.accept();
            break;
        case 2:
            server.accept();
            break;
        case 3:
            code.accept();
            break;
        case 4:
            tablet.accept();
            break;
        case 5:
            paired.accept();
            break;
        }
    }

    // Focus for the shown step (after StackLayout has shown it): the code step's boxes, else this item, so Return and
    // Escape reach the handlers below whatever button was clicked on the way. A step starts at its top.
    function enterStep() {
        scroller.contentY = 0;
        if (root.step === 2)
            server.enter();
        if (root.step !== 3)
            root.forceActiveFocus();
    }

    // Scrolls the card so the focused control and its ring are in view (a footer reached with Tab at the minimum
    // window). Anything focused outside the card's content is left alone.
    function showFocusItem() {
        let inside = root.focusItem;
        while (inside && inside !== content)
            inside = inside.parent;
        if (!inside || !scroller.interactive)
            return;
        const top = root.focusItem.mapToItem(scroller.contentItem, 0, 0).y - root.ring;
        const bottom = top + root.focusItem.height + 2 * root.ring;
        if (top < scroller.contentY)
            scroller.contentY = Math.max(0, top);
        else if (bottom > scroller.contentY + scroller.height)
            scroller.contentY = Math.min(bottom, scroller.contentHeight) - scroller.height;
    }

    focus: true
    onStepChanged: Qt.callLater(root.enterStep)
    // Later: the candidate list scrolls its own rows first.
    onFocusItemChanged: Qt.callLater(root.showFocusItem)
    Component.onCompleted: root.forceActiveFocus()

    Keys.onReturnPressed: root.acceptStep()
    Keys.onEnterPressed: root.acceptStep()
    Keys.onEscapePressed: {
        if (root.step === 2)
            root.step = 1;
        else if (root.step === 3)
            code.leave();
    }

    Connections {
        target: PairingController

        function onPaired() {
            root.step = 4;
        }
        // A pairing that ends in an error after the user went back, with the installation paired all the same: the code
        // step shows the error and offers the library (the server is not edited while paired).
        function onPairStateChanged() {
            if (root.step <= 2 && SyncStatus.paired && ["codeRejected", "sync10", "error"].indexOf(PairingController.pairState) >= 0)
                root.step = 3;
        }
    }

    Connections {
        // CR-E7-1: a cached "not paired" flag that turns out stale must not keep a paired user in first run. Once a
        // pairing runs or the user is past the server step, first run continues to its own end (the code step offers the
        // library when the pairing fails with the installation paired). A change only: opened while paired, first run
        // steps through as usual.
        target: SyncStatus

        function onPairedChanged() {
            if (SyncStatus.paired && root.step <= 2 && PairingController.pairState !== "pairing")
                root.finished();
        }
    }

    Rectangle {
        anchors.fill: parent
        color: Theme.bg
    }

    Rectangle {
        id: card
        objectName: "card"
        anchors.centerIn: parent
        width: Math.min(520, Math.max(0, parent.width - 48))
        height: Math.min(Math.max(0, parent.height - 48), Math.max(420, root.headerHeight + root.stepHeight + 44))
        radius: Theme.radiusPanel
        color: Theme.surface
        border.width: 1
        border.color: Theme.rule

        Flickable {
            id: scroller
            objectName: "cardScroller"
            // The card's padding (22/26), less one focus ring on every side: clipping cuts no ring.
            x: 26 - root.ring
            y: 22 - root.ring
            width: card.width - 52 + 2 * root.ring
            height: card.height - 44 + 2 * root.ring
            contentWidth: width
            contentHeight: content.height + 2 * root.ring
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            interactive: contentHeight > height

            Column {
                id: content
                x: root.ring
                y: root.ring
                width: scroller.width - 2 * root.ring
                spacing: 16

                Row {
                    id: progress
                    objectName: "progressBar"
                    width: parent.width
                    visible: root.step >= 2
                    spacing: 4
                    Accessible.role: Accessible.ProgressBar
                    Accessible.name: root.eyebrows[root.stepIndex]

                    Repeater {
                        model: 5

                        delegate: Rectangle {
                            id: segment

                            required property int index
                            readonly property bool on: segment.index < (root.step >= 5 ? 5 : root.step - 1)

                            objectName: "segment" + segment.index
                            width: (progress.width - 4 * progress.spacing) / 5
                            height: 4
                            radius: 2
                            color: segment.on ? Theme.accent : Theme.rule
                        }
                    }
                }

                Text {
                    id: eyebrow
                    objectName: "eyebrow"
                    visible: root.step >= 2
                    text: root.eyebrows[root.stepIndex]
                    textFormat: Text.PlainText
                    font: Theme.smallStrong
                    color: root.step >= 5 ? Theme.ok : Theme.accent
                }

                StackLayout {
                    // The current step fills the card's remaining height, so its footer sits at the card's bottom.
                    width: parent.width
                    height: Math.max(root.stepHeight, card.height - 44 - root.headerHeight)
                    currentIndex: root.stepIndex

                    StepWelcome {
                        id: welcome
                        onNext: root.step = 2
                    }
                    StepServer {
                        id: server
                        onNext: root.step = 3
                        onBack: root.step = 1
                    }
                    StepCode {
                        id: code
                        onBack: root.step = 2
                        onOpenLibrary: root.finished()
                    }
                    StepTablet {
                        id: tablet
                        onNext: root.step = 5
                    }
                    StepPaired {
                        id: paired
                        onNext: root.finished()
                    }
                }
            }
        }
    }

    HoverHandler {
        id: reasonHover
    }

    PlToolTip {
        // A disabled control gets no hover events: its reason is found under the pointer (Gates.reasonAt).
        readonly property string reason: reasonHover.hovered ? Gates.reasonAt(root, reasonHover.point.position.x, reasonHover.point.position.y) : ""

        objectName: "reasonTip"
        x: reasonHover.point.position.x + 12
        y: reasonHover.point.position.y + 18
        visible: reason !== ""
        text: reason
    }
}
