# baresip Freetz package builder

> **Multi-instance capable:** this script can generate multiple
> independent baresip packages so that several baresip instances run
> in parallel on the same FRITZ!Box (freetz-ng mod) (e.g. `baresip` plus
> `--name moe` → `baresip-moe`), each with its own service, user,
> configuration and ports. See [Usage](#usage) and
> [Runtime behaviour](#runtime-behaviour).

`freetz-ng-package.sh` builds a Freetz **external archive**
(`baresip.external`) from the ComeBack-Phone baresip tarball for the
FRITZ!Box 7590 (static MIPS binary `baresip-<COMMIT>-fritz7590-static.tar.gz`)
and adds the Freetz service integration needed to run it on the box:

- `etc/init.d/rc.baresip` — service script (start/stop/restart/status,
  autostart toggle, in the usual Freetz `modlibrc` style)
- `etc/default.baresip/baresip.cfg` — `BARESIP_ENABLED`, logging settings
- `etc/default.baresip/baresip_*.def` — WebUI file editors for the
  baresip `config`/`accounts`/`contacts` files (save = chmod 600 +
  restart if running)
- `usr/lib/cgi-bin/baresip.cgi` — WebUI page (status, start type,
  logging; deliberately free of `lang()` calls, see Troubleshooting)
- `baresip/` — verbatim upstream payload: `bin/baresip`, `baresip.sh`,
  `config/` (with `stdio` module disabled for service mode) and
  `share/baresip/*.wav`. Build artifacts (`include/`, `lib/*.a`) are
  not included.

The archive is a plain tar ending in `.external`, exactly like the
files fwmod creates; the Freetz external handler accepts nothing else.

## Requirements

On the build host: `bash`, `curl` or `wget`, `tar`, `sed`, `awk`
(standard on any Linux). No network needed with `--tarball` /
`--input-dir`. On the box: a Freetz firmware built with
**External processing** enabled (`EXTERNAL_ENABLED=y` in `.config`).

## Usage

```sh
# generate default instance (downloads pinned v0.4.0 tarball)
./freetz-ng-package.sh
# -> baresip.external

# second instance "moe" with its own ports
./freetz-ng-package.sh --name moe \
  --ctrl-port 4445 --netaudio-port 5001 --netaudio-tcp-port 5001 \
  --sip-port 5062 --rtp-range 20000-20099
# -> baresip-moe.external

# from a local tarball / already extracted directory
./freetz-ng-package.sh --tarball ~/baresip-....tar.gz
# useful if you want to edit the config files first:
./freetz-ng-package.sh --input-dir /path/to/extracted/baresip-tarball

# explicit output path
./freetz-ng-package.sh /tmp/my.external
```

Options: `--name`, `--url`, `--tarball`, `--input-dir`,
`--ctrl-port`, `--netaudio-port`, `--netaudio-tcp-port`, `--sip-port`,
`--rtp-range`, `--no-config`, `-h/--help`. Environment fallbacks:
`BARESIP_TARBALL_URL`, `BARESIP_TARBALL`. Input precedence:
`--input-dir` > `--tarball` > `--url` > env > built-in default URL.

## Installing on the FRITZ!Box

1. Flash a Freetz-ng image built with External enabled.
2. In the Freetz WebUI (`:81`): **Settings → External** — set the
   external directory to `/var/media/ftp/external` (internal NAND
   volume, ~350 MB free) and save.
3. **System → Firmware Update → external file upload**: choose the
   generated `.external`, target `/var/media/ftp/external`, tick
   *start external services after update*.
4. Open the **Baresip** page in the WebUI and configure:
   - *Configuration* links edit
     `/var/media/ftp/external/baresip/config/{config,accounts,contacts}`
     (replace the `REPLACE_WITH_...` placeholders; a FritzBox SIP
     extension must exist first)
   - *Start type*: autostart on/off (default: on)
   - *Logging*: optional logfile + rotation cap (default: off)

No reboot is needed after uploading; services register dynamically.
For updates, back up the `config/` directory first (re-uploading
overwrites it with templates), and don't tick *delete old files* when
installing additional instances.

Manual equivalent over SSH:

```sh
mkdir -p /var/media/ftp/external
tar -xf baresip.external -C /var/media/ftp/external
/etc/init.d/rc.external start
```

## Runtime behaviour

- Runs as a dedicated system user named like the package (`baresip`,
  or `baresip-<name>`), created at load time; config directory forced
  to `0700`, config files to `0600` on every start — they contain SIP
  and control passwords, so NAS/SMB editing is intentionally denied.
- Autostart follows the Freetz `static.pkg`/`rc.external` mechanism
  (internal storage is started by `rc.mod`'s NAND special case).
- Logging: off by default (`/dev/null`). With `BARESIP_LOGFILE` set,
  output is appended to that file; at service start a file larger
  than `BARESIP_LOG_MAX` (default 102400 bytes) is rotated to
  `<file>.1`. Baresip itself has no log rotation — keep debug logging
  in `/tmp` if you don't want persistent writes.
- **Ports are per instance, not per provider.** One instance can
  register any number of SIP accounts over its single SIP port.
  Multiple instances on the same box/process host need distinct
  `ctrl_tcp`, `netaudio`, `sip_port` and RTP range values. Without
  port options the script warns about collisions but still builds;
  adjust ports in the packaged config (script options) or later in
  the WebUI raw editor. Listen addresses default to `0.0.0.0`
  (upstream); the FritzBox firewall blocks inbound WAN by default.

## Updating baresip

Download a newer upstream tarball, rebuild the archive
(`--tarball <newfile>` or update the default URL), re-upload as
above. The firmware itself does not need to be reflashed.

With `--no-config` the archive omits the upstream
`config/config`, `config/accounts` and `config/contacts` files, so
unpacking it on the box leaves the existing configuration untouched
only the binary, scripts and sounds are updated. Use it for
updates of already-configured instances (port options are then
ignored, since the on-box config is kept). For a fresh installation
omit `--no-config`. When uploading an update archive, do not tick
*delete old files*.

## Troubleshooting

- Service doesn't start: check `/var/log/external.log`; verify
  `/mod/external/baresip/baresip.sh` exists, external directory
  setting matches the upload target, and `ps` shows the process
  under the `baresip` user.
- `*** error: language not set ***` on Freetz pages: an upstream
  quirk of non-multilingual (non-`FREETZ_LANG_XX`) firmware builds —
  `/bin/lang` refuses to run. The generated baresip CGI avoids
  `lang()` altogether; other stock pages may still show it.
- Suspect a logfile is being written somewhere: inspect
  `ls -l /proc/$(pidof baresip)/fd` and optionally
  `strace -p $(pidof baresip)` writing the trace to `/tmp`.
