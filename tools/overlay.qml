// Click-through status overlay for natro-linux (display only, takes no input).
// Reads the log that `natro run` writes to $XDG_RUNTIME_DIR/natro-linux.log.
// Start:  quickshell -p tools/overlay.qml        (NATRO_LOG=/path to override)
// Needs a wlr-layer-shell compositor (Hyprland, Sway, KDE).
import QtQuick
import QtQuick.Layouts
import Quickshell
import Quickshell.Io
import Quickshell.Wayland

ShellRoot {
    id: root
    property string logPath: Quickshell.env("NATRO_LOG") || ((Quickshell.env("XDG_RUNTIME_DIR") || "/tmp") + "/natro-linux.log")
    property string status: "Waiting"
    property string detail: "for natro run"
    property string field: "-"
    property string pattern: "-"
    property string limit: "-"
    property string slot: "-"
    property bool paused: false
    property bool stopped: false
    property real startTs: 0
    property real phaseTs: 0
    property real now: Date.now()
    property int trips: 0
    property var events: []

    function fmt(ms) {
        if (ms <= 0) return "0:00";
        const s = Math.floor(ms / 1000), h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60, x = s % 60;
        return (h > 0 ? h + ":" + String(m).padStart(2, "0") : m) + ":" + String(x).padStart(2, "0");
    }
    function push(ts, text) {
        const t = new Date(ts).toLocaleTimeString(Qt.locale(), "HH:mm:ss");
        events = [t + "  " + text].concat(events).slice(0, 5);
    }
    function parse(line) {
        const m = line.match(/^\[(\S+)\s+(\w+)\s*\]\s(.*)$/);
        if (!m || m[2] === "DEBUG") return;
        const ts = Date.parse(m[1]), msg = m[3];
        if (m[2] === "ERROR") { push(ts, "! " + msg); return; }
        if (msg.startsWith("natro-linux")) {          // new run: reset everything
            startTs = ts; trips = 0; paused = false; stopped = false; events = [];
            status = "Starting"; detail = ""; return;
        }
        const s = msg.match(/^\[([^\]]+)\]\s*(.*)$/);
        if (s) {
            status = s[1]; detail = s[2]; phaseTs = ts; stopped = false;
            if (status === "Startup") slot = (detail.match(/hive slot (\d+)/) || [, "-"])[1];
            if (status === "Gathering" && detail.includes(" - limit ")) {
                trips += 1;
                const g = detail.split(" - ");
                field = g[0] || "-"; limit = (g[1] || "-").replace("limit ", ""); pattern = g[2] || "-";
            }
            if (status === "Stopped") stopped = true;
            push(ts, s[1] + (s[2] ? " · " + s[2].split(" - ")[0] : ""));
        } else if (msg === "pausing" || msg === "resuming") {
            paused = msg === "pausing"; push(ts, paused ? "Paused (F2)" : "Resumed (F2)");
        } else if (msg === "stopping" || msg.startsWith("macro stopped")) {
            stopped = true; status = "Stopped"; detail = msg; push(ts, msg);
        }
    }

    // `tail -F` follows the file across the truncation that each new `tee` does.
    Process {
        running: true
        command: ["tail", "-n", "500", "-F", root.logPath]
        stdout: SplitParser { onRead: line => root.parse(line) }
    }
    Timer { interval: 1000; running: true; repeat: true; onTriggered: root.now = Date.now() }

    PanelWindow {
        anchors { top: true; right: true }
        margins { top: 58; right: 26 }
        exclusionMode: ExclusionMode.Ignore
        WlrLayershell.layer: WlrLayer.Overlay
        WlrLayershell.namespace: "natro-overlay"
        WlrLayershell.keyboardFocus: WlrKeyboardFocus.None
        mask: Region {}                 // empty input region = clicks pass through
        color: "transparent"
        implicitWidth: 300
        implicitHeight: card.implicitHeight

        Rectangle {
            id: card
            width: parent.width
            implicitHeight: col.implicitHeight + 24
            radius: 10
            color: "#e6141210"
            border.color: "#f2b632"
            border.width: 1

            ColumnLayout {
                id: col
                anchors { left: parent.left; right: parent.right; top: parent.top; margins: 12 }
                spacing: 6

                RowLayout {
                    Layout.fillWidth: true
                    Text { text: "Natro Macro"; color: "#f2b632"; font { pixelSize: 17; bold: true } }
                    Text { text: "linux"; color: "#8a8070"; font.pixelSize: 12; Layout.alignment: Qt.AlignBottom }
                    Item { Layout.fillWidth: true }
                    Rectangle {
                        radius: 4; implicitHeight: 20; implicitWidth: badge.implicitWidth + 12
                        color: root.stopped ? "#5a2020" : root.paused ? "#5a4a10" : "#1f4a24"
                        Text {
                            id: badge; anchors.centerIn: parent
                            text: root.stopped ? "STOPPED" : root.paused ? "PAUSED" : "RUNNING"
                            color: root.stopped ? "#ff8a80" : root.paused ? "#ffd54f" : "#8ee39a"
                            font { pixelSize: 11; bold: true; letterSpacing: 1 }
                        }
                    }
                }

                Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: "#3a332a" }

                Text {
                    Layout.fillWidth: true
                    text: root.status + (root.detail ? "  " + root.detail.split(" - ")[0] : "")
                    color: "#f4ede0"; font.pixelSize: 15; elide: Text.ElideRight
                }

                GridLayout {
                    columns: 2; columnSpacing: 14; rowSpacing: 3
                    Layout.fillWidth: true
                    Repeater {
                        model: [
                            ["Field", root.field],
                            ["Pattern", root.pattern],
                            ["Limit", root.limit],
                            [root.status === "Gathering" ? "Gathering" : "Phase", root.fmt(root.phaseTs ? root.now - root.phaseTs : 0)],
                            ["Runtime", root.fmt(root.startTs && !root.stopped ? root.now - root.startTs : 0)],
                            ["Trips", String(root.trips)],
                            ["Hive slot", root.slot]
                        ]
                        delegate: RowLayout {
                            required property var modelData
                            Layout.columnSpan: 2
                            Text { text: modelData[0]; color: "#8a8070"; font.pixelSize: 13; Layout.preferredWidth: 78 }
                            Text { text: modelData[1]; color: "#f4ede0"; font { pixelSize: 13; family: "monospace" } }
                        }
                    }
                }

                Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: "#3a332a" }

                Repeater {
                    model: root.events
                    Text {
                        required property string modelData
                        Layout.fillWidth: true
                        text: modelData; color: "#b8ad98"; elide: Text.ElideRight
                        font { pixelSize: 11; family: "monospace" }
                    }
                }

                Text { text: "F1 start · F2 pause · F3 stop"; color: "#5e574c"; font.pixelSize: 10 }
            }
        }
    }
}
