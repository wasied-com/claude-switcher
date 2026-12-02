#!/bin/bash
# Installs the usage publisher as a LaunchAgent (every 5 minutes). Idempotent: re-run it after changing publish.py.
#   - copies publish.py to ~/Library/Application Support/claude-switcher/publisher/ (stable, outside any worktree);
#   - writes ~/Library/LaunchAgents/com.maxime.claude-switcher-publisher.plist (log: ~/Library/Logs/claude-switcher/publisher.log);
#   - when ~/Claude is on the external SSD, routes the plist through /bin/bash with the guard tool (launchd cannot reach the SSD itself);
#   - (re)loads the agent and runs it once.
set -euo pipefail
LABEL="com.maxime.claude-switcher-publisher"
HERE="$(cd "$(dirname "$0")" && pwd)"
DEST="$HOME/Library/Application Support/claude-switcher/publisher"
LOGDIR="$HOME/Library/Logs/claude-switcher"
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
RELAY="$HOME/Library/Application Support/claude-remote-control/guards/relay-external.py"

mkdir -p "$DEST" "$LOGDIR"
install -m 644 "$HERE/publish.py" "$DEST/publish.py"

cat > "$PLIST" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>$LABEL</string>
	<key>ProgramArguments</key>
	<array>
		<string>/usr/bin/python3</string>
		<string>-I</string>
		<string>$DEST/publish.py</string>
	</array>
	<key>EnvironmentVariables</key>
	<dict>
		<key>PATH</key>
		<string>/usr/bin:/bin:/usr/sbin:/sbin</string>
		<key>SWITCHER_LOG</key>
		<string>$LOGDIR/publisher.log</string>
	</dict>
	<key>StartInterval</key>
	<integer>300</integer>
	<key>RunAtLoad</key>
	<true/>
	<key>ProcessType</key>
	<string>Standard</string>
	<key>StandardOutPath</key>
	<string>$LOGDIR/publisher.log</string>
	<key>StandardErrorPath</key>
	<string>$LOGDIR/publisher.log</string>
</dict>
</plist>
PLIST
plutil -lint "$PLIST" >/dev/null

# The vault read by publish.py lives under ~/Claude (external SSD on the Mac mini): relay through bash (no-op elsewhere).
if [ -f "$RELAY" ]; then /usr/bin/python3 "$RELAY" --apply --only "$LABEL" || true; fi

launchctl bootout "gui/$(id -u)/$LABEL" 2>/dev/null || true
launchctl bootstrap "gui/$(id -u)" "$PLIST"
launchctl kickstart -k "gui/$(id -u)/$LABEL"
echo "installed $LABEL"
