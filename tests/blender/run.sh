#!/bin/sh
# End-to-end test of the Blender add-on against a real Studio Link:
# two `salt studio serve` links (live and save settings) in the GNOME
# SDK, and Blender (Flathub) running link_test.py headless, which also
# plays Studio's plugin. Settings and keys live under target/e2e only.
#
#   tests/blender/run.sh
set -eu
cd "$(dirname "$0")/../.."
E2E=$PWD/target/e2e
rm -rf "$E2E"
mkdir -p "$E2E/live/salt" "$E2E/save/salt"
printf '[link]\nport = 13571\n' >"$E2E/live/salt/config.toml"
printf '[link]\nport = 13572\nblender_sync = "save"\nblender_scale = 2.0\n' >"$E2E/save/salt/config.toml"

./sdk.sh cargo build -q -p salt
./sdk.sh target/debug/salt studio blender-addon "$E2E/salt_link.py"

serve() {
	./sdk.sh env XDG_CONFIG_HOME="$E2E/$1" XDG_DATA_HOME="$E2E/$1" target/debug/salt studio serve \
		>"$E2E/$1.log" 2>&1 &
}
serve live
LIVE=$!
serve save
SAVE=$!
trap 'kill $LIVE $SAVE 2>/dev/null || true' EXIT INT TERM
for i in $(seq 50); do
	[ -s "$E2E/live/salt/link-token" ] && [ -s "$E2E/save/salt/link-token" ] && break
	sleep 0.2
done

# Blender's own settings and add-ons go to target/e2e too.
flatpak run --env=SALT_E2E="$E2E" --env=SALT_LINK_PORT=13571 \
	--env=BLENDER_USER_RESOURCES="$E2E/blender" \
	--env=SALT_LINK_TOKEN="$(cat "$E2E/live/salt/link-token")" \
	org.blender.Blender -b --factory-startup --python-exit-code 1 --python "$PWD/tests/blender/link_test.py"
