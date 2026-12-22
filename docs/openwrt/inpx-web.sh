#!/bin/sh /etc/rc.common

USE_PROCD=1
START=99
STOP=01

disk=/mnt/inpx
iface=lan
port=12380
account=inpxweb

start_service() {
	local addr uid
	local app="$disk/app/inpx-web" data="$disk/data" books="$disk/books"

	# Never create the library on the internal overlay if the disk is late.
	if ! awk -v path="$disk" '$2 == path && $4 ~ /(^|,)rw(,|$)/ { ok=1 } END { exit !ok }' /proc/mounts; then
		logger -t inpx-web "Waiting for a writable mount at $disk"
		return 0
	fi
	if [ ! -x "$app" ] || [ ! -f "$books/library.inpx" ] || [ ! -d "$data/tmp" ]; then
		logger -t inpx-web "Check $app, $books/library.inpx and $data/tmp"
		return 0
	fi
	uid=$(id -u "$account" 2>/dev/null)
	if [ -z "$uid" ] || [ "$uid" = 0 ]; then
		logger -t inpx-web "Missing non-root account: $account"
		return 0
	fi

	. /lib/functions/network.sh
	network_get_ipaddr addr "$iface"
	case "$addr" in
		''|0.0.0.0)
			logger -t inpx-web "Waiting for an IPv4 address on $iface"
			return 0
			;;
	esac

	procd_open_instance
	procd_set_param command "$app" "--host=$addr" "--port=$port" \
		"--data-dir=$data" "--temp-dir=$data/tmp" \
		"--lib-dir=$books" "--inpx=$books/library.inpx"
	procd_set_param user "$account"
	procd_set_param env \
		INPX_RESOURCE_PROFILE=economy INPX_LOW_MEMORY_MODE=true \
		"HOME=$data" "TMPDIR=$data/tmp"
	procd_set_param stdout 1
	procd_set_param stderr 1
	procd_set_param respawn 3600 10 3
	procd_close_instance
}

service_triggers() {
	procd_add_reload_interface_trigger "$iface"
	procd_add_reload_mount_trigger "$disk"
}
