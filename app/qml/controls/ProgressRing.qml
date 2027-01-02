// SPDX-License-Identifier: AGPL-3.0-or-later
import QtQuick
import QtQuick.Shapes
import Paperline.Style

// Progress ring (spec §4.3 rail sync indicator, 28 px; §4.4.7 download placeholder; the approved design's spinner).
// indeterminate: a turning quarter arc, which stands still under reduced motion; offline: the offline glyph instead.
Item {
    id: ring

    property real value: 0
    property bool indeterminate: false
    property int diameter: 28
    property real thickness: ring.diameter * 3.5 / 36
    property string label: ""
    property bool offline: false

    implicitWidth: ring.diameter
    implicitHeight: ring.diameter
    Accessible.role: Accessible.ProgressBar
    Accessible.name: ring.label
    Accessible.description: (ring.indeterminate || ring.offline) ? "" : qsTr("%1 percent").arg(Math.round(Math.max(0, Math.min(1, ring.value)) * 100))

    Shape {
        id: arcs
        anchors.fill: parent
        visible: !ring.offline
        preferredRendererType: Shape.CurveRenderer

        ShapePath {
            strokeColor: Theme.rule
            strokeWidth: ring.thickness
            fillColor: "transparent"

            PathAngleArc {
                centerX: ring.diameter / 2
                centerY: ring.diameter / 2
                radiusX: (ring.diameter - ring.thickness) / 2
                radiusY: (ring.diameter - ring.thickness) / 2
                startAngle: 0
                sweepAngle: 360
            }
        }

        ShapePath {
            strokeColor: Theme.accent
            strokeWidth: ring.thickness
            fillColor: "transparent"
            capStyle: ShapePath.RoundCap

            PathAngleArc {
                centerX: ring.diameter / 2
                centerY: ring.diameter / 2
                radiusX: (ring.diameter - ring.thickness) / 2
                radiusY: (ring.diameter - ring.thickness) / 2
                startAngle: -90
                sweepAngle: ring.indeterminate ? 90 : 360 * Math.max(0, Math.min(1, ring.value))
            }
        }
    }

    RotationAnimator {
        id: spin
        objectName: "spin"
        target: arcs
        from: 0
        to: 360
        duration: Theme.spinMs
        loops: Animation.Infinite
        running: ring.indeterminate && ring.visible && !Theme.reducedMotion
    }

    Icon {
        anchors.centerIn: parent
        visible: ring.offline
        iconName: "wifi-off"
        size: Math.round(ring.diameter * 0.64)
        color: Theme.ink2
    }
}
