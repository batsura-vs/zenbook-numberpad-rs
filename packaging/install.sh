#!/usr/bin/env bash
set -euo pipefail

project=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
binary="${1:-$project/bin/zenbook-numberpad}"

if (( EUID == 0 )); then
    printf '%s\n' 'Запусти ./packaging/install.sh из обычного терминала GNOME, без sudo в начале.' >&2
    exit 1
fi
if [[ ! -x "$binary" ]]; then
    printf 'Исполняемый файл не найден: %s\n' "$binary" >&2
    exit 1
fi
case $(< /sys/class/dmi/id/product_name) in
    'ASUS Zenbook 14 UX3405CA_UX3405CA') touchpad='i2c-ASUP1415:00' ;;
    'ZenBook UX325JA_UX325JA') touchpad='i2c-ASUE140A:00' ;;
    *)
        printf '%s\n' 'Этот пакет предназначен для ASUS Zenbook 14 UX3405CA и UX325JA.' >&2
        exit 1
        ;;
esac
systemctl --user is-active --quiet graphical-session.target

sudo install -Dm755 -- "$binary" /usr/local/bin/zenbook-numberpad
sudo install -Dm644 -- "$project/packaging/70-zenbook-numberpad.rules" /etc/udev/rules.d/70-zenbook-numberpad.rules
sudo install -Dm644 -- "$project/packaging/zenbook-numberpad.service" /etc/systemd/user/zenbook-numberpad.service
sudo modprobe uinput
sudo udevadm control --reload
sudo udevadm trigger --action=add /sys/class/misc/uinput
sudo udevadm trigger --action=change --subsystem-match=input --sysname-match='event[0-9]*' --property-match=ID_INPUT_TOUCHPAD=1 --parent-match="/sys/bus/i2c/devices/$touchpad"
sudo udevadm trigger --action=change --subsystem-match=hidraw --parent-match="/sys/bus/i2c/devices/$touchpad"
sudo udevadm settle

/usr/local/bin/zenbook-numberpad --check
systemctl --user daemon-reload
systemctl --user enable zenbook-numberpad.service
systemctl --user restart zenbook-numberpad.service
