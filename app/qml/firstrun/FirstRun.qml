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
// steps come after the pairing and have no Back). The card stays inside the window: its content scrolls when a step
// needs more height than the window gives. `finished` leaves first run (Main.qml routes to the library, CR-E7-1).
Item {
    id: root

    property int step: 1
    readonly property int stepIndex: Math.max(0, Math.min(4, root.step - 1))
    readonly property var eyebrows: ["", qsTr("STEP 1 OF 4 · SERVER"), qsTr("STEP 2 OF 4 · PAIR"), qsTr("STEP 3 OF 4 · TABLET · OPTIONAL"), qsTr("DONE")]
    // The shown step's own height: the card grows with it.
    readonly property real stepHeight: [welcome.implicitHeight, server.implicitHeight, code.implicitHeight, tablet.implicitHeight, paired.implicitHeight][root.stepIndex]
    // The bar and the eyebrow above the step, with the spacing after each.
    readonly property real headerHeight: root.step >= 2 ? progress.height + eyebrow.implicitHeight + 2 * content.spacing : 0

    signal finished

    // Focus for the shown step (after StackLayout has shown it): the code step's boxes, else this item, so Return and
    // Escape reach the handlers below whatever button was clicked on the way.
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

    function enterStep() {
        if (root.step === 2)
            server.enter();
        if (root.step !== 3)
            root.forceActiveFocus();
    }

    focus: true
    onStepChanged: Qt.callLater(root.enterStep)
    Component.onCompleted: root.forceActiveFocus()

    Keys.onReturnPressed: root.acceptStep()
    Keys.onEnterPressed: root.acceptStep()
    Keys.onEscapePressed: {
        if (root.step === 2 || root.step === 3)
            root.step -= 1;
    }

    Connections {
        target: PairingController

        function onPaired() {
            root.step = 4;
        }
    }

    Connections {
        // CR-E7-1: a cached "not paired" flag that turns out stale must not keep a paired user in first run. Once a
        // pairing runs or the user is past the server step, first run continues to its own end.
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
            x: 26
            y: 22
            width: card.width - 52
            height: card.height - 44
            contentWidth: width
            contentHeight: content.height
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            interactive: contentHeight > height

            Column {
                id: content
                width: scroller.width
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
                    font: Theme.smallStrong
                    color: root.step >= 5 ? Theme.ok : Theme.accent
                }

                StackLayout {
                    // The current step fills the card's remaining height, so its footer sits at the card's bottom.
                    width: parent.width
                    height: Math.max(root.stepHeight, scroller.height - root.headerHeight)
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
