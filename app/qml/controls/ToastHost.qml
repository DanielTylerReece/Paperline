// SPDX-License-Identifier: AGPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import Paperline.Style

// The toasts of one window (spec §4.2: bottom centre, 4 s by default, persistent for errors and conflict notices).
// At most three are shown; a new one drops the oldest non-persistent toast.
Item {
    id: host

    property int timeoutMs: Theme.toastMs
    property int nextId: 1
    readonly property int count: toasts.count

    signal actionTriggered(int toastId)

    function show(text: string, actionText: string, persistent: bool, error: bool): int {
        const toastId = host.nextId++;
        toasts.append({
            toastId: toastId,
            text: text,
            actionText: actionText,
            persistent: persistent || error,
            error: error
        });
        while (toasts.count > 3) {
            let dropped = false;
            for (let i = 0; i < toasts.count && !dropped; ++i) {
                if (!toasts.get(i).persistent) {
                    toasts.remove(i);
                    dropped = true;
                }
            }
            if (!dropped)
                toasts.remove(0);
        }
        return toastId;
    }

    function dismiss(toastId: int) {
        for (let i = 0; i < toasts.count; ++i) {
            if (toasts.get(i).toastId === toastId) {
                toasts.remove(i);
                return;
            }
        }
    }

    anchors.fill: parent

    ListModel {
        id: toasts
    }

    Column {
        anchors.horizontalCenter: parent.horizontalCenter
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 24
        spacing: 8

        Repeater {
            model: toasts

            delegate: Toast {
                id: toastItem

                required property int toastId

                // parent is null while a removed delegate is torn down.
                anchors.horizontalCenter: parent ? parent.horizontalCenter : undefined
                onAction: {
                    host.actionTriggered(toastItem.toastId);
                    host.dismiss(toastItem.toastId);
                }
                onDismissed: host.dismiss(toastItem.toastId)

                Timer {
                    running: !toastItem.persistent
                    interval: host.timeoutMs
                    onTriggered: host.dismiss(toastItem.toastId)
                }
            }
        }
    }
}
