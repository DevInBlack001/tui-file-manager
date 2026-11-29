#!/usr/bin/env bash
# install.sh - Build and install the binary named in meta.json, write
# default config, and report optional dependency status.
set -euo pipefail

# ---------------------------------------------------------------------------
# Resolve the repo root from this script's location (no hardcoded paths).
# ---------------------------------------------------------------------------
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# ---------------------------------------------------------------------------
# Name/version - meta.json is this project's single source of truth (see
# build.rs, which fails the Rust build if Cargo.toml's own name/version
# fields ever disagree with it).
# ---------------------------------------------------------------------------
read_meta() {
    grep -o "\"$1\"[[:space:]]*:[[:space:]]*\"[^\"]*\"" "${SCRIPT_DIR}/meta.json" \
        | sed -E 's/.*:[[:space:]]*"([^"]*)"/\1/'
}
NAME="$(read_meta name)"
VERSION="$(read_meta version)"

# ---------------------------------------------------------------------------
# Flags
# ---------------------------------------------------------------------------
AUTO_YES=false
for arg in "$@"; do
    case "${arg}" in
        --yes|-y) AUTO_YES=true ;;
        *) ;;
    esac
done

# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------
info()    { printf '\033[1;34m[info]\033[0m  %s\n' "$*"; }
ok()      { printf '\033[1;32m[ ok ]\033[0m  %s\n' "$*"; }
warn()    { printf '\033[1;33m[warn]\033[0m  %s\n' "$*"; }
err()     { printf '\033[1;31m[err ]\033[0m  %s\n' "$*" >&2; }
die()     { err "$*"; exit 1; }

ask_yn() {
    local prompt="$1"
    if [[ "${AUTO_YES}" == true ]]; then
        return 0
    fi
    local reply
    read -r -p "${prompt} [y/N] " reply
    [[ "${reply}" =~ ^[Yy]$ ]]
}

# ---------------------------------------------------------------------------
# 1. Check cargo
# ---------------------------------------------------------------------------
if ! command -v cargo &>/dev/null; then
    die "cargo not found. Install Rust via: rustup (https://rustup.rs) or pacman -S rust"
fi

# ---------------------------------------------------------------------------
# 2. Check rustc >= 1.80
# ---------------------------------------------------------------------------
if ! command -v rustc &>/dev/null; then
    die "rustc not found. Install Rust via: rustup or pacman -S rust"
fi

RUSTC_VERSION="$(rustc --version 2>/dev/null | awk '{print $2}')"
# Parse major.minor from "1.80.0" or "1.80.0-nightly" etc.
RUSTC_MAJOR="$(printf '%s' "${RUSTC_VERSION}" | cut -d. -f1)"
RUSTC_MINOR="$(printf '%s' "${RUSTC_VERSION}" | cut -d. -f2 | grep -o '^[0-9]*')"

if [[ -z "${RUSTC_MAJOR}" || -z "${RUSTC_MINOR}" ]]; then
    warn "Could not parse rustc version '${RUSTC_VERSION}'; proceeding anyway."
elif [[ "${RUSTC_MAJOR}" -lt 1 ]] || \
     [[ "${RUSTC_MAJOR}" -eq 1 && "${RUSTC_MINOR}" -lt 80 ]]; then
    die "rustc ${RUSTC_VERSION} is too old; ${NAME} requires >= 1.80. Run: rustup update"
else
    ok "rustc ${RUSTC_VERSION} (>= 1.80)"
fi

# ---------------------------------------------------------------------------
# 3. Auto-install chafa via pacman (Arch only)
# ---------------------------------------------------------------------------
if ! command -v chafa &>/dev/null; then
    if command -v pacman &>/dev/null; then
        info "chafa not found - installing via pacman..."
        pacman -S --noconfirm chafa
        ok "chafa installed"
    else
        warn "chafa not found. Image preview will be unavailable."
        warn "Install manually: https://hpjansson.org/chafa/"
    fi
else
    ok "chafa found ($(command -v chafa))"
fi

# ---------------------------------------------------------------------------
# 4. Advisory check for optional tools
# ---------------------------------------------------------------------------
OPTIONAL_MISSING=()

check_optional() {
    local cmd="$1"
    local pkg="$2"
    if command -v "${cmd}" &>/dev/null; then
        ok "${cmd} found ($(command -v "${cmd}"))"
    else
        warn "${cmd} not found  ->  pacman -S ${pkg}"
        OPTIONAL_MISSING+=("${pkg}")
    fi
}

info "Checking optional tools..."
check_optional ffmpegthumbnailer ffmpegthumbnailer
check_optional bat               bat
check_optional trash             trash-cli

# ---------------------------------------------------------------------------
# 5. Install the file-transfer plugin (ftctl/filetransferd) - fim delegates
#    ALL copy/move operations to it, so without it paste is a no-op.
# ---------------------------------------------------------------------------
FTCTL_REPO="https://github.com/DevInBlack001/arch-transfer-manager.git"
FTCTL_CLONE_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}/tui-fm/file-transfer"

resolve_ftctl() {
    if [[ -n "${TFM_FTCTL_PATH:-}" && -f "${TFM_FTCTL_PATH}" ]]; then
        printf '%s' "${TFM_FTCTL_PATH}"
        return 0
    fi
    if [[ -f "${HOME}/.local/bin/ftctl" ]]; then
        printf '%s' "${HOME}/.local/bin/ftctl"
        return 0
    fi
    command -v ftctl 2>/dev/null
}

if FTCTL_BIN="$(resolve_ftctl)" && [[ -n "${FTCTL_BIN}" ]]; then
    ok "ftctl found (${FTCTL_BIN})"
elif ask_yn "ftctl not found. Install the file-transfer plugin (${FTCTL_REPO})?"; then
    if ! command -v git &>/dev/null; then
        warn "git not found; cannot install the file-transfer plugin automatically."
        warn "Install manually: ${FTCTL_REPO}"
    else
        if [[ -d "${FTCTL_CLONE_DIR}/.git" ]]; then
            info "Updating existing checkout at ${FTCTL_CLONE_DIR}..."
            git -C "${FTCTL_CLONE_DIR}" pull --ff-only
        else
            info "Cloning ${FTCTL_REPO}..."
            mkdir -p "$(dirname "${FTCTL_CLONE_DIR}")"
            git clone "${FTCTL_REPO}" "${FTCTL_CLONE_DIR}"
        fi
        info "Running the file-transfer plugin's own installer (requires python3 + rsync)..."
        if [[ "${AUTO_YES}" == true ]]; then
            "${FTCTL_CLONE_DIR}/install.sh" --yes
        else
            "${FTCTL_CLONE_DIR}/install.sh"
        fi
        ok "file-transfer plugin installed"
    fi
else
    warn "Skipped. Paste (copy/move) will show 'ftctl not found' until it's installed: ${FTCTL_REPO}"
fi

# ---------------------------------------------------------------------------
# 6. Build the release binary
# ---------------------------------------------------------------------------
info "Building ${NAME} ${VERSION} (release)..."
cargo build --release --manifest-path "${SCRIPT_DIR}/Cargo.toml"
ok "Build complete"

BINARY="${SCRIPT_DIR}/target/release/${NAME}"
if [[ ! -f "${BINARY}" ]]; then
    die "Expected binary not found at ${BINARY}"
fi

# ---------------------------------------------------------------------------
# 7. Install the binary
# ---------------------------------------------------------------------------
INSTALL_DIR="${INSTALL_DIR:-${HOME}/.local/bin}"
mkdir -p "${INSTALL_DIR}"

DEST="${INSTALL_DIR}/${NAME}"
if [[ -f "${DEST}" ]]; then
    info "Replacing existing ${NAME} at ${DEST}"
fi
# Copy next to the target and rename over it: a running fim keeps its old
# inode, so updating works while fim is open ("Text file busy" otherwise).
cp "${BINARY}" "${DEST}.new.$$"
mv -f "${DEST}.new.$$" "${DEST}"
ok "Installed: ${DEST}"

# ---------------------------------------------------------------------------
# 8. Write default config (only if not present)
#
# Kept in sync with Config's own first-run default in src/config/mod.rs
# (default_toml_content()) - fim writes the same content itself on first
# run, so this only matters when install.sh runs before fim ever has.
# ---------------------------------------------------------------------------
CONFIG_DIR="${XDG_CONFIG_HOME:-${HOME}/.config}/tui-fm"
CONFIG_FILE="${CONFIG_DIR}/config.toml"

if [[ -f "${CONFIG_FILE}" ]]; then
    info "Config already present, skipping: ${CONFIG_FILE}"
else
    mkdir -p "${CONFIG_DIR}"
    cat > "${CONFIG_FILE}" <<'EOF'
# fim configuration
# https://github.com/DevInBlack001/tui-file-manager

[ui]
show_hidden         = false
sort_key            = "name"    # name | size | mtime | type
sort_reverse        = false
sidebar_width_pct   = 18
preview_width_pct   = 36
layout_mode         = "left"    # left | right | top | no_sidebar | no_preview | disks
sidebar_row_spacing = 1         # blank rows between sidebar entries
show_icons          = true
view_mode           = "list"    # list | compact | detailed | grid | tree | columns
toolbar             = true      # toolbar + breadcrumb rows (auto-hidden on small terminals)
item_size           = 0         # item view size, -2 to 3 (+/- and Ctrl+wheel adjust it live)

[preview]
enabled          = true
max_text_lines   = 200
image_renderer   = "auto"
video_thumbs     = true

[theme]
source = "auto"

[bookmarks]
# work_dir = "~/Work"
custom = []

[transfer]
# ftctl_path = "~/.local/bin/ftctl"

[recents]
max_entries = 50
EOF
    ok "Default config written: ${CONFIG_FILE}"
fi

# ---------------------------------------------------------------------------
# 9. Desktop entry - lets ${NAME} show up in app launchers/menus (including
#    Omarchy's own) and handle folders opened from other apps (MimeType plus
#    %U). Rewritten when its content differs from this installer's, so
#    updates reach existing installs; identical content is left alone.
# ---------------------------------------------------------------------------
DESKTOP_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}/applications"
DESKTOP_FILE="${DESKTOP_DIR}/${NAME}.desktop"

DESKTOP_CONTENT="[Desktop Entry]
Type=Application
Name=${NAME}
GenericName=File Manager
Comment=Keyboard-driven TUI file manager for Arch/Omarchy
TryExec=${NAME}
Exec=${NAME} %U
Terminal=true
Icon=system-file-manager
Categories=System;FileManager;FileTools;ConsoleOnly;
MimeType=inode/directory;
Keywords=files;filemanager;terminal;tui;
StartupNotify=false"

DESKTOP_CHANGED=false
if [[ -f "${DESKTOP_FILE}" && "$(<"${DESKTOP_FILE}")" == "${DESKTOP_CONTENT}" ]]; then
    info "Desktop entry already up to date: ${DESKTOP_FILE}"
else
    if [[ -f "${DESKTOP_FILE}" ]]; then
        info "Desktop entry differs, rewriting: ${DESKTOP_FILE}"
    fi
    mkdir -p "${DESKTOP_DIR}"
    printf '%s\n' "${DESKTOP_CONTENT}" > "${DESKTOP_FILE}"
    DESKTOP_CHANGED=true
    ok "Desktop entry written: ${DESKTOP_FILE}"
fi
if [[ "${DESKTOP_CHANGED}" == true ]] && command -v update-desktop-database &>/dev/null; then
    update-desktop-database "${DESKTOP_DIR}" &>/dev/null || true
    ok "Desktop database updated: ${DESKTOP_DIR}"
fi

# Make ${NAME} the default folder handler (xdg-open on a folder, browsers'
# "show in folder"). Only changes the setting when it differs.
DEFAULT_FOLDER_HANDLER=unchanged
if command -v xdg-mime &>/dev/null; then
    # Read the explicit setting from mimeapps.list: `xdg-mime query default`
    # also reports apps that merely list the type in the desktop database,
    # which would hide that nothing was ever chosen.
    MIMEAPPS="${XDG_CONFIG_HOME:-${HOME}/.config}/mimeapps.list"
    CURRENT_HANDLER=""
    if [[ -f "${MIMEAPPS}" ]]; then
        CURRENT_HANDLER="$(grep -m1 '^inode/directory=' "${MIMEAPPS}" 2>/dev/null | cut -d= -f2 | cut -d';' -f1 || true)"
    fi
    if [[ "${CURRENT_HANDLER}" == "${NAME}.desktop" ]]; then
        info "Default folder handler is already ${NAME}.desktop"
    else
        if xdg-mime default "${NAME}.desktop" inode/directory; then
            DEFAULT_FOLDER_HANDLER="${NAME}.desktop (was: ${CURRENT_HANDLER:-none})"
            ok "Default folder handler set: inode/directory -> ${NAME}.desktop (was: ${CURRENT_HANDLER:-none})"
        else
            warn "xdg-mime could not set the default folder handler"
        fi
    fi
else
    warn "xdg-mime not found; set the default folder handler to ${NAME}.desktop yourself."
fi

# ---------------------------------------------------------------------------
# 9b. org.freedesktop.FileManager1 helper (D-Bus). Lets apps that call
#     ShowFolders/ShowItems (browsers, chat clients) open ${NAME} in a
#     terminal. Never overwrites another file manager's service file.
# ---------------------------------------------------------------------------
HELPER_NAME="${NAME}-filemanager1"
HELPER_SRC="${SCRIPT_DIR}/packaging/${HELPER_NAME}"
HELPER_DEST="${INSTALL_DIR}/${HELPER_NAME}"
DBUS_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}/dbus-1/services"
DBUS_FILE="${DBUS_DIR}/org.freedesktop.FileManager1.service"
DBUS_CONTENT="[D-BUS Service]
Name=org.freedesktop.FileManager1
Exec=${HELPER_DEST}"
FM1_STATUS=skipped

if [[ ! -f "${HELPER_SRC}" ]]; then
    warn "${HELPER_SRC} not found; skipping the FileManager1 helper."
elif [[ -f "${DBUS_FILE}" ]] && ! grep -q "${HELPER_NAME}" "${DBUS_FILE}"; then
    warn "Another file manager owns ${DBUS_FILE}; not overwriting it."
    warn "Skipped the FileManager1 helper. Remove that file to let ${NAME} handle ShowFolders/ShowItems."
else
    if [[ -f "${HELPER_DEST}" ]] && cmp -s "${HELPER_SRC}" "${HELPER_DEST}"; then
        info "FileManager1 helper already up to date: ${HELPER_DEST}"
    else
        install -m755 "${HELPER_SRC}" "${HELPER_DEST}"
        ok "FileManager1 helper installed: ${HELPER_DEST}"
    fi
    if [[ -f "${DBUS_FILE}" && "$(<"${DBUS_FILE}")" == "${DBUS_CONTENT}" ]]; then
        info "D-Bus service file already up to date: ${DBUS_FILE}"
    else
        mkdir -p "${DBUS_DIR}"
        printf '%s\n' "${DBUS_CONTENT}" > "${DBUS_FILE}"
        ok "D-Bus service file written: ${DBUS_FILE}"
    fi
    FM1_STATUS="installed"
    if [[ -f /usr/share/dbus-1/services/org.freedesktop.FileManager1.service ]] \
        && ! grep -q "${HELPER_NAME}" /usr/share/dbus-1/services/org.freedesktop.FileManager1.service; then
        warn "A system-wide FileManager1 service exists; the one in your home directory takes precedence."
    fi
    if ! command -v python3 &>/dev/null || ! python3 -c 'import gi' &>/dev/null; then
        warn "python-gobject not found  ->  pacman -S python-gobject (the helper needs it)"
        OPTIONAL_MISSING+=("python-gobject")
    fi
    if ! command -v xdg-terminal-exec &>/dev/null; then
        warn "xdg-terminal-exec not found; the helper cannot open a terminal without it."
    fi
fi

# ---------------------------------------------------------------------------
# 10. Summary
# ---------------------------------------------------------------------------
printf '\n'
ok "${NAME} ${VERSION} installation complete."
info "Binary  : ${DEST}"
info "Config  : ${CONFIG_FILE}"
info "App menu: ${DESKTOP_FILE}"
info "Folders : default handler ${DEFAULT_FOLDER_HANDLER}"
info "D-Bus   : FileManager1 helper ${FM1_STATUS}"
if FTCTL_BIN="$(resolve_ftctl)" && [[ -n "${FTCTL_BIN}" ]]; then
    info "ftctl   : ${FTCTL_BIN}"
else
    warn "ftctl   : not installed - copy/move will be unavailable until it is"
fi

if [[ "${#OPTIONAL_MISSING[@]}" -gt 0 ]]; then
    warn "Optional deps not installed: ${OPTIONAL_MISSING[*]}"
    warn "To install all optional deps: pacman -S ${OPTIONAL_MISSING[*]}"
fi

if [[ ":${PATH}:" != *":${INSTALL_DIR}:"* ]]; then
    warn "${INSTALL_DIR} is not in your PATH."
    warn "Add to your shell config:  export PATH=\"\${HOME}/.local/bin:\${PATH}\""
fi
