#!/bin/bash
#
# freetz-ng-package.sh - build a baresip .external upload archive
#
# Takes the ComeBack-Phone baresip payload for the FRITZ!Box 7590 (static
# MIPS binary) and wraps the runtime parts (bin/baresip, baresip.sh,
# config/, share/baresip/*.wav) into a Freetz "external" archive together
# with the Freetz service integration generated below:
#
#   etc/init.d/rc.<pkg>                 service script (start/stop/autostart)
#   etc/default.<pkg>/<pkg>.cfg         <VAR>_ENABLED / logging settings
#   etc/default.<pkg>/<pkg>_*.def       WebUI file-editor definitions
#   usr/lib/cgi-bin/<pkg>.cgi           Freetz WebUI page (status + links)
#   <pkg>/...                           upstream payload (verbatim layout)
#
# The service runs as a dedicated system user named like the package
# ("baresip" by default, "baresip-<name>" for additional instances). The
# config directory is forced to 0700 and the config files to 0600 on every
# service start. Logging is off by default (/dev/null); set <VAR>_LOGFILE
# in the WebUI cfg to a file (e.g. /tmp/baresip.log) to enable it. At
# service start a logfile larger than <VAR>_LOG_MAX (default 102400
# bytes) is rotated to "<file>.1".
#
# Multiple instances: use --name <name> to build additional, independent
# instances (e.g. --name moe -> package baresip-moe, output
# baresip-moe.external, payload dir baresip-moe/, user baresip-moe).
# Instances can run side by side, but each needs distinct ports
# (ctrl_tcp, netaudio, SIP, RTP range) - the script warns about likely
# collisions but still builds. Upstream defaults are used unless the
# port options below are given.
#
# Install on the box (after setting MOD_EXTERNAL_DIRECTORY to
# /var/media/ftp/external in Freetz -> Settings -> External):
#   http://192.168.178.1:81  System -> Firmware Update -> external file,
#   target directory /var/media/ftp/external, "start external services"
#   ticked. For additional instances do NOT tick "delete old files".
# The archive is a plain tar (like fwmod creates), ending in .external.
#
# Usage:
#   ./freetz-ng-package.sh [options] [output.external]
#
# Options:
#   --name <name>            instance name (default instance: baresip;
#                            --name moe builds package baresip-moe)
#   --url <url>              download upstream tarball from URL
#   --tarball <file>         use local upstream tarball file
#   --input-dir <dir>        use already extracted upstream directory
#   --ctrl-port <port>       ctrl_tcp listen port (default 4444)
#   --netaudio-port <port>   netaudio UDP/TCP port (default 5000)
#   --netaudio-tcp-port <p>  netaudio TCP port (default: = netaudio port)
#   --sip-port <port>        SIP listen port (default 5060)
#   --rtp-range <a-b>        RTP port range (default 10000-20000)
#   --no-config              exclude upstream config files (config/accounts/
#                            contacts) from the archive - for updates that
#                            must keep the on-box configuration untouched
#
# Input precedence: --input-dir > --tarball > --url > environment >
# built-in default URL. Environment fallbacks:
#   BARESIP_TARBALL_URL, BARESIP_TARBALL
#
set -eu

DEFAULT_URL='https://github.com/evermind-zz/comeback-phone/releases/download/v0.4.0/baresip-fe4cdde0-fritz7590-static.tar.gz'

usage() {
	cat <<EOF
Usage: $0 [options] [output.external]

Builds a baresip .external archive (see header comments in the script).

Options:
  --name <name>            instance name (default: baresip; moe -> baresip-moe)
  --url <url>              download upstream tarball from URL
  --tarball <file>         use local upstream tarball file
  --input-dir <dir>        use already extracted upstream directory
  --ctrl-port <port>       ctrl_tcp listen port (default 4444)
  --netaudio-port <port>   netaudio port (default 5000)
  --netaudio-tcp-port <p>  netaudio TCP port (default: netaudio port)
  --sip-port <port>        SIP listen port (default 5060)
  --rtp-range <a-b>        RTP port range (default 10000-20000)
  --no-config              exclude upstream config files (update mode)
  -h, --help               show this help

Environment fallbacks: BARESIP_TARBALL_URL, BARESIP_TARBALL
(see header comments).
EOF
}

die() {
	echo "ERROR: $*" 1>&2
	exit 1
}

warn() {
	echo "WARNING: $*" 1>&2
}

validate_port() {
	case $1 in
		''|*[!0-9]*) die "invalid port: $1" ;;
	esac
	if [ "$1" -lt 1 ] || [ "$1" -gt 65535 ]; then
		die "port out of range (1-65535): $1"
	fi
}

NAME=baresip
URL_ARG=
TARBALL_ARG=
INPUT_DIR=
CTRL_PORT=
NET_PORT=
NETTCP_PORT=
SIP_PORT=
RTP_RANGE=
NO_CONFIG=0
OUT_ARG=

while [ $# -gt 0 ]; do
	case $1 in
		-h|--help)
			usage
			exit 0
			;;
		--name)
			[ $# -ge 2 ] || die "--name needs an argument"
			NAME=$2
			shift 2
			;;
		--url)
			[ $# -ge 2 ] || die "--url needs an argument"
			URL_ARG=$2
			shift 2
			;;
		--tarball)
			[ $# -ge 2 ] || die "--tarball needs an argument"
			TARBALL_ARG=$2
			shift 2
			;;
		--input-dir)
			[ $# -ge 2 ] || die "--input-dir needs an argument"
			INPUT_DIR=$2
			shift 2
			;;
		--ctrl-port)
			[ $# -ge 2 ] || die "--ctrl-port needs an argument"
			CTRL_PORT=$2
			shift 2
			;;
		--netaudio-port)
			[ $# -ge 2 ] || die "--netaudio-port needs an argument"
			NET_PORT=$2
			shift 2
			;;
		--netaudio-tcp-port)
			[ $# -ge 2 ] || die "--netaudio-tcp-port needs an argument"
			NETTCP_PORT=$2
			shift 2
			;;
		--sip-port)
			[ $# -ge 2 ] || die "--sip-port needs an argument"
			SIP_PORT=$2
			shift 2
			;;
		--rtp-range)
			[ $# -ge 2 ] || die "--rtp-range needs an argument"
			RTP_RANGE=$2
			shift 2
			;;
		--no-config)
			NO_CONFIG=1
			shift
			;;
		--)
			shift
			[ $# -eq 1 ] || die "expected at most one output path after --"
			OUT_ARG=$1
			shift
			;;
		-*)
			die "unknown option: $1 (see --help)"
			;;
		*)
			[ -z "$OUT_ARG" ] || die "at most one output path is allowed"
			OUT_ARG=$1
			shift
			;;
	esac
done

# --- instance / package naming -------------------------------------------------

case $NAME in
	''|*[!a-z0-9-]*)
		die "invalid --name '$NAME' (use lowercase letters, digits and dashes, starting with a letter)"
		;;
	[a-z]*)
		;;
	*)
		die "invalid --name '$NAME' (must start with a lowercase letter)"
		;;
esac
case $NAME in
	*-)
		die "invalid --name '$NAME' (must not end with a dash)"
		;;
esac

if [ "$NAME" = "baresip" ]; then
	PKG=baresip
	TITLE="Baresip"
else
	PKG="baresip-$NAME"
	TITLE="Baresip ($NAME)"
fi
USER=$PKG
VARPREFIX=$(printf '%s' "$PKG" | tr 'a-z-' 'A-Z_')

# --- port validation / collision warnings --------------------------------------

[ -z "$CTRL_PORT" ] || validate_port "$CTRL_PORT"
[ -z "$NET_PORT" ] || validate_port "$NET_PORT"
[ -z "$NETTCP_PORT" ] || validate_port "$NETTCP_PORT"
[ -z "$SIP_PORT" ] || validate_port "$SIP_PORT"
if [ -n "$RTP_RANGE" ]; then
	case $RTP_RANGE in
		*[!0-9-]*)
			die "invalid --rtp-range '$RTP_RANGE' (expected <start>-<end>)"
			;;
	esac
	RTP_START=${RTP_RANGE%%-*}
	RTP_END=${RTP_RANGE##*-}
	[ "$RTP_START" != "$RTP_RANGE" ] && [ "$RTP_END" != "$RTP_RANGE" ] || \
		die "invalid --rtp-range '$RTP_RANGE' (expected <start>-<end>)"
	validate_port "$RTP_START"
	validate_port "$RTP_END"
	[ "$RTP_START" -lt "$RTP_END" ] || \
		die "invalid --rtp-range '$RTP_RANGE' (start must be smaller than end)"
else
	RTP_START=10000
	RTP_END=20000
fi

EFF_CTRL=${CTRL_PORT:-4444}
EFF_NET=${NET_PORT:-5000}
EFF_NETTCP=${NETTCP_PORT:-$EFF_NET}
EFF_SIP=${SIP_PORT:-5060}

if [ "$PKG" != "baresip" ] && \
   [ -z "$CTRL_PORT" ] && [ -z "$NET_PORT" ] && [ -z "$SIP_PORT" ] && [ -z "$RTP_RANGE" ]; then
	warn "no port options given for instance '$PKG': upstream defaults (ctrl 4444, netaudio 5000, SIP 5060, RTP 10000-20000) will collide with other baresip instances on the same box. Pass --ctrl-port/--netaudio-port/--sip-port/--rtp-range or edit the ports in the WebUI config editor. Building anyway."
fi
if [ "$EFF_NET" -ge "$RTP_START" ] && [ "$EFF_NET" -le "$RTP_END" ]; then
	warn "netaudio port $EFF_NET lies inside RTP range $RTP_START-$RTP_END; baresip may fail to bind it. Building anyway."
fi
if [ "$EFF_CTRL" = "$EFF_NETTCP" ]; then
	warn "ctrl port and netaudio TCP port are both $EFF_CTRL; they may collide on TCP. Building anyway."
fi

# --- input source selection -----------------------------------------------------

SOURCES=0
[ -n "$INPUT_DIR" ] && SOURCES=$((SOURCES + 1))
[ -n "$TARBALL_ARG" ] && SOURCES=$((SOURCES + 1))
[ -n "$URL_ARG" ] && SOURCES=$((SOURCES + 1))
[ "$SOURCES" -le 1 ] || \
	die "specify only one of --input-dir, --tarball, --url"

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
OUT=${OUT_ARG:-$SCRIPT_DIR/$PKG.external}
case $OUT in
	/*) ;;
	*) OUT=$PWD/$OUT ;;
esac

TMPDIR_WORK=$(mktemp -d "${TMPDIR:-/tmp}/baresip-pkg.XXXXXX") || die "mktemp failed"
cleanup() { rm -rf "$TMPDIR_WORK"; }
trap cleanup EXIT

validate_payload() {
	[ -f "$1/bin/baresip" ] || die "bin/baresip not found in input: $1"
	[ -f "$1/baresip.sh" ] || die "baresip.sh not found in input: $1"
	[ -f "$1/config/config" ] || die "config/config not found in input: $1"
}

if [ -n "$INPUT_DIR" ]; then
	[ -d "$INPUT_DIR" ] || die "input dir not found: $INPUT_DIR"
	SRC=$(CDPATH= cd -- "$INPUT_DIR" && pwd)
	validate_payload "$SRC"
	echo "Using input dir: $SRC"
elif [ -n "$TARBALL_ARG" ] || { [ -z "$URL_ARG" ] && [ -z "$INPUT_DIR" ] && [ -n "${BARESIP_TARBALL:-}" ]; }; then
	TARBALL_FILE=${TARBALL_ARG:-$BARESIP_TARBALL}
	[ -f "$TARBALL_FILE" ] || die "tarball not found: $TARBALL_FILE"
	echo "Using tarball: $TARBALL_FILE"
	mkdir -p "$TMPDIR_WORK/upstream"
	tar -xzf "$TARBALL_FILE" -C "$TMPDIR_WORK/upstream" || die "extracting tarball failed"
	set -- "$TMPDIR_WORK"/upstream/*/
	[ -d "$1" ] || die "unexpected tarball layout (no top directory)"
	SRC=${1%/}
	validate_payload "$SRC"
else
	URL=${URL_ARG:-${BARESIP_TARBALL_URL:-$DEFAULT_URL}}
	echo "Downloading $URL"
	TARBALL=$TMPDIR_WORK/upstream.tar.gz
	if command -v curl >/dev/null 2>&1; then
		curl -fsSL -o "$TARBALL" "$URL" || die "download failed (curl)"
	elif command -v wget >/dev/null 2>&1; then
		wget -O "$TARBALL" "$URL" || die "download failed (wget)"
	else
		die "neither curl nor wget found"
	fi
	mkdir -p "$TMPDIR_WORK/upstream"
	tar -xzf "$TARBALL" -C "$TMPDIR_WORK/upstream" || die "extracting tarball failed"
	set -- "$TMPDIR_WORK"/upstream/*/
	[ -d "$1" ] || die "unexpected tarball layout (no top directory)"
	SRC=${1%/}
	validate_payload "$SRC"
fi
command -v file >/dev/null 2>&1 && file "$SRC/bin/baresip" || true

# --- assemble external tree -----------------------------------------------------

EXT=$TMPDIR_WORK/external
mkdir -p \
	"$EXT/etc/init.d" \
	"$EXT/etc/default.$PKG" \
	"$EXT/usr/lib/cgi-bin" \
	"$EXT/$PKG/bin" \
	"$EXT/$PKG/share/baresip"

# upstream payload (runtime parts only, copied - input is never modified)
cp "$SRC/baresip.sh" "$EXT/$PKG/baresip.sh"
cp "$SRC/bin/baresip" "$EXT/$PKG/bin/baresip"
cp -a "$SRC/share/baresip/." "$EXT/$PKG/share/baresip/"
if [ "$NO_CONFIG" -eq 1 ]; then
	warn "--no-config: archive contains no upstream config files (config/accounts/contacts); it requires an existing on-box configuration (update mode)"
	if [ -n "$CTRL_PORT" ] || [ -n "$NET_PORT" ] || [ -n "$NETTCP_PORT" ] || [ -n "$SIP_PORT" ] || [ -n "$RTP_RANGE" ]; then
		warn "port options are ignored with --no-config (the existing on-box config is kept unchanged)"
	fi
else
	mkdir -p "$EXT/$PKG/config"
	cp "$SRC/config/config" "$SRC/config/accounts" "$SRC/config/contacts" \
		"$EXT/$PKG/config/"
fi

if [ "$NO_CONFIG" -eq 0 ]; then
# Service mode: stdin is /dev/null, so the interactive stdio module would
# spin on EOF. Disable it in the packaged config (re-enable via WebUI editor
# if you run baresip manually in a terminal).
sed -i 's|^module[[:space:]]*stdio\.so.*|#& (disabled for service mode: stdin is /dev/null)|' \
	"$EXT/$PKG/config/config"

# optional port overrides in the packaged config copy
if [ -n "$CTRL_PORT" ]; then
	sed -i -E "s|^(ctrl_tcp_listen[[:space:]]+.*):[0-9]+|\1:$CTRL_PORT|" \
		"$EXT/$PKG/config/config"
fi
if [ -n "$NET_PORT" ]; then
	sed -i -E "s|^netaudio_port[[:space:]]+.*|netaudio_port $NET_PORT|" \
		"$EXT/$PKG/config/config"
fi
if [ -n "$NETTCP_PORT" ]; then
	sed -i -E "s|^netaudio_tcp_port[[:space:]]+.*|netaudio_tcp_port $NETTCP_PORT|" \
		"$EXT/$PKG/config/config"
fi
if [ -n "$RTP_RANGE" ]; then
	sed -i -E "s|^rtp_ports[[:space:]]+.*|rtp_ports $RTP_RANGE|" \
		"$EXT/$PKG/config/config"
fi
if [ -n "$SIP_PORT" ]; then
	if grep -q '^sip_port[[:space:]]' "$EXT/$PKG/config/config"; then
		sed -i -E "s|^sip_port[[:space:]]+.*|sip_port $SIP_PORT|" \
			"$EXT/$PKG/config/config"
	else
		printf 'sip_port %s\n' "$SIP_PORT" >> "$EXT/$PKG/config/config"
	fi
fi
fi

chmod 755 "$EXT/$PKG/baresip.sh" "$EXT/$PKG/bin/baresip"
if [ "$NO_CONFIG" -eq 0 ]; then
	chmod 700 "$EXT/$PKG/config"
	chmod 600 "$EXT/$PKG/config/config" "$EXT/$PKG/config/accounts" \
		"$EXT/$PKG/config/contacts"
fi
find "$EXT/$PKG/share" -type d -exec chmod 755 {} +
find "$EXT/$PKG/share" -type f -exec chmod 644 {} +

# external registration markers (read by rc.external on the box)
: > "$EXT/.external"
printf '%s\n' "$PKG" > "$EXT/$PKG.pkg"

# --- etc/init.d/rc.<pkg> (template, placeholders substituted below) -------------

cat > "$EXT/etc/init.d/rc.$PKG" <<'RC_EOF'
#!/bin/sh

DAEMON=%%PKG%%
DAEMON_LONG_NAME="%%TITLE%%"
CONF_NAME=%%PKG%%
DAEMON_BIN=baresip
PID_FILE=/var/run/%%PKG%%.pid
EXT_PAYLOAD=/mod/external/%%PKG%%
CONFIG_DIR=$EXT_PAYLOAD/config
. /etc/init.d/modlibrc

config() {
	modlib_add_user_and_group %%USER%%

	if [ -d "$CONFIG_DIR" ]; then
		chown -R %%USER%%:%%USER%% "$CONFIG_DIR"
		chmod 700 "$CONFIG_DIR"
		for f in "$CONFIG_DIR"/*; do
			[ -f "$f" ] && chmod 600 "$f"
		done
	fi

	if [ -n "$%%VARPREFIX%%_LOGFILE" ]; then
		local logdir=$(dirname "$%%VARPREFIX%%_LOGFILE")
		mkdir -p "$logdir"
		if [ -f "$%%VARPREFIX%%_LOGFILE" ]; then
			local max=$%%VARPREFIX%%_LOG_MAX
			case $max in
				''|*[!0-9]*) max=102400 ;;
			esac
			local size=$(wc -c < "$%%VARPREFIX%%_LOGFILE" | awk '{print $1}')
			[ -n "$size" -a "$size" -gt "$max" ] && \
				mv -f "$%%VARPREFIX%%_LOGFILE" "$%%VARPREFIX%%_LOGFILE.1"
		fi
		touch "$%%VARPREFIX%%_LOGFILE" 2>/dev/null
		chown %%USER%%:%%USER%% "$%%VARPREFIX%%_LOGFILE" 2>/dev/null
		chmod 600 "$%%VARPREFIX%%_LOGFILE" 2>/dev/null
	fi
	return 0
}

start() {
	if [ ! -x "$EXT_PAYLOAD/baresip.sh" ]; then
		echo "Baresip payload not found in $EXT_PAYLOAD (external storage mounted?)." 1>&2
		return 1
	fi
	config
	local logfile=${%%VARPREFIX%%_LOGFILE:-/dev/null}
	: > "$PID_FILE" 2>/dev/null || { mkdir -p "$(dirname "$PID_FILE")"; : > "$PID_FILE"; }
	chown %%USER%%:%%USER%% "$PID_FILE"
	echo -n "Starting ${DAEMON_LONG_NAME} ... "
	start-stop-daemon -S -b -q -m -p "$PID_FILE" -n baresip \
		-c %%USER%%:%%USER%% \
		-a /bin/sh -- -c "exec '$EXT_PAYLOAD/baresip.sh' >>'$logfile' 2>&1 </dev/null"
	local rv=$?
	[ $rv -eq 0 ] && echo "done." || echo "failed."
	return $rv
}

case $1 in
	""|load)
		modlib_add_user_and_group %%USER%%
		if [ -r "/mod/etc/default.%%PKG%%/%%PKG%%_config.def" ]; then
			modreg file %%PKG%% config 'config' 0 "%%PKG%%_config"
			modreg file %%PKG%% accounts 'accounts' 0 "%%PKG%%_accounts"
			modreg file %%PKG%% contacts 'contacts' 0 "%%PKG%%_contacts"
		else
			echo "Baresip external config definitions not found, skipping file registration." 1>&2
		fi
		if [ -r "/mod/usr/lib/cgi-bin/%%PKG%%.cgi" ]; then
			modreg cgi '%%PKG%%' '%%TITLE%%'
		else
			echo "Baresip CGI not found, skipping page registration." 1>&2
		fi
		modreg daemon $DAEMON

		modlib_start $%%VARPREFIX%%_ENABLED
		;;
	unload)
		modunreg file %%PKG%%
		modunreg cgi '%%PKG%%'
		modunreg daemon $DAEMON
		modlib_stop
		;;
	start)
		modlib_start
		;;
	stop)
		modlib_stop
		;;
	restart)
		modlib_restart
		;;
	status)
		modlib_status
		;;
	*)
		echo "Usage: $0 [load|unload|start|stop|restart|status]" 1>&2
		exit 1
		;;
esac

exit 0
RC_EOF

# --- etc/default.<pkg>/<pkg>.cfg ------------------------------------------------

cat > "$EXT/etc/default.$PKG/$PKG.cfg" <<'CFG_EOF'
export %%VARPREFIX%%_ENABLED='yes'
export %%VARPREFIX%%_LOGFILE=''
export %%VARPREFIX%%_LOG_MAX='102400'
CFG_EOF

# --- etc/default.<pkg>/<pkg>_*.def (generic WebUI file editor) ------------------

cat > "$EXT/etc/default.$PKG/$PKG""_config.def" <<'DEF1_EOF'
CONFIG_FILE='/mod/external/%%PKG%%/config/config'
CONFIG_SAVE='chown %%USER%%:%%USER%% "$CONFIG_FILE"; chmod 600 "$CONFIG_FILE"; if [ "$(/mod/etc/init.d/rc.%%PKG%% status)" = "running" ]; then /mod/etc/init.d/rc.%%PKG%% restart; fi;'
CONFIG_TYPE='text'
CAPTION='%%TITLE%%: config'
DEF1_EOF

cat > "$EXT/etc/default.$PKG/$PKG""_accounts.def" <<'DEF2_EOF'
CONFIG_FILE='/mod/external/%%PKG%%/config/accounts'
CONFIG_SAVE='chown %%USER%%:%%USER%% "$CONFIG_FILE"; chmod 600 "$CONFIG_FILE"; if [ "$(/mod/etc/init.d/rc.%%PKG%% status)" = "running" ]; then /mod/etc/init.d/rc.%%PKG%% restart; fi;'
CONFIG_TYPE='text'
CAPTION='%%TITLE%%: accounts'
DEF2_EOF

cat > "$EXT/etc/default.$PKG/$PKG""_contacts.def" <<'DEF3_EOF'
CONFIG_FILE='/mod/external/%%PKG%%/config/contacts'
CONFIG_SAVE='chown %%USER%%:%%USER%% "$CONFIG_FILE"; chmod 600 "$CONFIG_FILE"; if [ "$(/mod/etc/init.d/rc.%%PKG%% status)" = "running" ]; then /mod/etc/init.d/rc.%%PKG%% restart; fi;'
CONFIG_TYPE='text'
CAPTION='%%TITLE%%: contacts'
DEF3_EOF

# --- usr/lib/cgi-bin/<pkg>.cgi --------------------------------------------------
# NOTE: intentionally avoids Freetz' lang() helper - on non-XX (developer
# multilingual) firmware builds /bin/lang only prints
# "*** error: language not set ***". Labels here are plain English.

cat > "$EXT/usr/lib/cgi-bin/$PKG.cgi" <<'CGI_EOF'
#!/bin/sh

. /usr/lib/libmodcgi.sh
[ -r /etc/options.cfg ] && . /etc/options.cfg

bs_pid=$(cat /var/run/%%PKG%%.pid 2>/dev/null)
bs_state="stopped"
if [ -n "$bs_pid" ] && kill -0 "$bs_pid" 2>/dev/null; then
	bs_state="running (PID $bs_pid)"
fi
bs_payload="not found (/mod/external/%%PKG%%)"
[ -x /mod/external/%%PKG%%/baresip.sh ] && bs_payload="/mod/external/%%PKG%%"
bs_log="-"
if [ -n "$%%VARPREFIX%%_LOGFILE" ]; then
	if [ -f "$%%VARPREFIX%%_LOGFILE" ]; then
		bs_logsize=$(wc -c < "$%%VARPREFIX%%_LOGFILE" | awk '{print $1}')
		bs_log="$(html "$%%VARPREFIX%%_LOGFILE") ($bs_logsize bytes)"
	else
		bs_log="$(html "$%%VARPREFIX%%_LOGFILE") (not created yet)"
	fi
fi
bs_enabled=$%%VARPREFIX%%_ENABLED
bs_yes=
bs_no=
if [ "$bs_enabled" = "no" ]; then
	bs_no=' checked="checked"'
else
	bs_yes=' checked="checked"'
fi

sec_begin "Status"

cat << EOF
<p>Service: <b>$bs_state</b><br>
Payload: $(html "$bs_payload")<br>
Log: $bs_log</p>
EOF

sec_end

sec_begin "Start type"

cat << EOF
<h2>
<input id="bs_en_yes" type="radio" name="enabled" value="yes"$bs_yes>
<label for="bs_en_yes">Automatic (autostart)</label><br>
<input id="bs_en_no" type="radio" name="enabled" value="no"$bs_no>
<label for="bs_en_no">Manual</label>
</h2>
EOF

sec_end

sec_begin "Configuration"

cat << EOF
<ul>
<li><a href="$(href file %%PKG%% config)">Edit config</a></li>
<li><a href="$(href file %%PKG%% accounts)">Edit accounts</a></li>
<li><a href="$(href file %%PKG%% contacts)">Edit contacts</a></li>
</ul>
<p>Saving restarts the service if it is running. Credentials are shown in
plain text - administrators only.</p>
EOF

sec_end

sec_begin "Logging"

cat << EOF
<p><label for="bs_logfile">Log file (empty = /dev/null, absolute path):</label>
<input id="bs_logfile" type="text" name="logfile" size="40" maxlength="255" value="$(html "$%%VARPREFIX%%_LOGFILE")"></p>
<p><label for="bs_logmax">Max size before rotation at start (bytes):</label>
<input id="bs_logmax" type="text" name="log_max" size="8" maxlength="8" value="$(html "$%%VARPREFIX%%_LOG_MAX")"></p>
<p>If exceeded, the file is moved to .1 at the next start.
Baresip itself has no log rotation.</p>
EOF

sec_end
CGI_EOF

# --- substitute instance placeholders -------------------------------------------

for f in \
	"$EXT/etc/init.d/rc.$PKG" \
	"$EXT/etc/default.$PKG/$PKG.cfg" \
	"$EXT/etc/default.$PKG/${PKG}_config.def" \
	"$EXT/etc/default.$PKG/${PKG}_accounts.def" \
	"$EXT/etc/default.$PKG/${PKG}_contacts.def" \
	"$EXT/usr/lib/cgi-bin/$PKG.cgi"
do
	sed -i \
		-e "s|%%PKG%%|$PKG|g" \
		-e "s|%%USER%%|$USER|g" \
		-e "s|%%VARPREFIX%%|$VARPREFIX|g" \
		-e "s|%%TITLE%%|$TITLE|g" \
		"$f"
done
grep -rq '%%' "$EXT/etc" "$EXT/usr" && die "unsubstituted placeholders remain in generated files"

chmod 755 "$EXT/etc/init.d/rc.$PKG" "$EXT/usr/lib/cgi-bin/$PKG.cgi"
chmod 644 "$EXT/etc/default.$PKG/"* "$EXT/$PKG.pkg"
find "$EXT" -type d -exec chmod 755 {} +

# --- pack (plain tar, like fwmod creates .external) ------------------------------

( cd "$EXT" && tar --sort=name -cf "$OUT" . ) 2>/dev/null || \
	( cd "$EXT" && tar -cf "$OUT" . ) || die "packing failed"

echo
echo "Created: $OUT ($(wc -c < "$OUT") bytes)"
command -v sha256sum >/dev/null 2>&1 && sha256sum "$OUT" || true
echo "Package: $PKG  user: $USER  varprefix: $VARPREFIX"
if [ "$NO_CONFIG" -eq 1 ]; then
	echo "Ports: unchanged (taken from the existing on-box configuration)"
else
	echo "Ports: ctrl_tcp=$EFF_CTRL netaudio=$EFF_NET netaudio_tcp=$EFF_NETTCP sip=$EFF_SIP rtp=$RTP_START-$RTP_END"
fi
echo
echo "Contents:"
tar -tvf "$OUT"
echo
echo "Install: Freetz WebUI (:81) -> System -> Firmware Update ->"
echo "external file, target directory /var/media/ftp/external,"
echo "tick 'start external services after update'."
if [ "$PKG" != "baresip" ]; then
	echo "NOTE: additional instance - do NOT tick 'delete old external files',"
	echo "      that would wipe the other baresip instance(s)."
fi
if [ "$NO_CONFIG" -eq 1 ]; then
	echo "NOTE: --no-config update archive without upstream config files;"
	echo "      do NOT tick 'delete old external files', and make sure an"
	echo "      existing configuration is present on the box."
fi
