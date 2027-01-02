#!/bin/sh
# Levy installer: downloads the latest release of levyc for this platform.
#   curl -fsSL https://raw.githubusercontent.com/Darknessking13/levy/HEAD/install.sh | sh
# If Levy is already installed it asks what to do. To skip the question:
#   ... | sh -s -- --update | --reinstall | --uninstall | --skill [--yes]
# --skill only adds the Levy agent skill to the current directory.
# Options (environment variables):
#   LEVY_VERSION   tag to install (default: latest release)
#   LEVY_HOME      install root   (default: ~/.levy)
#   LEVY_BIN_DIR   launcher dir   (default: ~/.local/bin)
#   LEVY_SKILL_DIR skills folder  (default: ./.agents/skills)
#   NO_COLOR       set to turn off colors and animation
set -eu

REPO="Darknessking13/levy"

# ---- output -----------------------------------------------------------------

ANIM=0
P="" B="" G="" Y="" R="" D="" N=""
FRAMES='| / - \'
OK="ok" BAD="x" WARN="!" DOT="*"

setup_ui() {
    if [ -t 1 ] && [ -z "${NO_COLOR:-}" ] && [ "${TERM:-dumb}" != dumb ]; then
        ANIM=1
        esc=$(printf '\033')
        P="$esc[35m" B="$esc[1m" G="$esc[32m" Y="$esc[33m" R="$esc[31m" D="$esc[2m" N="$esc[0m"
    fi
    case "${LC_ALL:-${LC_CTYPE:-${LANG:-}}}" in
        *UTF-8*|*utf-8*|*UTF8*|*utf8*)
            FRAMES='⠋ ⠙ ⠹ ⠸ ⠼ ⠴ ⠦ ⠧ ⠇ ⠏'
            OK="✔" BAD="✘" WARN="▲" DOT="●" ;;
    esac
}

say()  { printf '%s\n' "  $P$DOT$N $*"; }
good() { printf '%s\n' "  $G$OK$N $*"; }
warn() { printf '%s\n' "  $Y$WARN$N $*"; }
die()  { printf '%s\n' "  $R$BAD error:$N $*" >&2; exit 1; }

nap() { sleep 0.08 2>/dev/null || sleep 1; }

banner() {
    [ "$ANIM" = 1 ] || return 0
    printf '\n'
    for line in \
        ' _                  ' \
        '| |    _____   ___   _ ' \
        '| |   / _ \ \ / / | | |' \
        '| |__|  __/\ V /| |_| |' \
        '|_____\___| \_/  \__, |' \
        '                 |___/ '
    do
        printf '%s\n' "  $P$B$line$N"
        nap
    done
    printf '%s\n\n' "  ${D}a systems language that compiles to C11$N"
}

# spin "message" command...  : run a command with a spinner; returns its status.
SPIN_PID=""
spin() {
    msg=$1; shift
    if [ "$ANIM" != 1 ]; then
        say "$msg"
        "$@"
        return
    fi
    "$@" 2>"$tmp/err" &
    SPIN_PID=$!
    printf '\033[?25l'
    while kill -0 "$SPIN_PID" 2>/dev/null; do
        for f in $FRAMES; do
            printf '\r  %s%s%s %s' "$P" "$f" "$N" "$msg"
            nap
            kill -0 "$SPIN_PID" 2>/dev/null || break
        done
    done
    status=0
    wait "$SPIN_PID" || status=$?
    SPIN_PID=""
    printf '\r\033[K\033[?25h'
    if [ "$status" = 0 ]; then
        good "$msg"
    else
        printf '%s\n' "  $R$BAD$N $msg"
        cat "$tmp/err" >&2
    fi
    return "$status"
}

# ---- helpers ----------------------------------------------------------------

need() { command -v "$1" >/dev/null 2>&1 || die "'$1' is required"; }
fetch() { curl -fsSL --retry 3 "$@"; }

# With "curl | sh", stdin is the script itself, so answers come from /dev/tty.
has_tty() { (: </dev/tty) 2>/dev/null; }
ask() {
    printf '%s' "  $P?$N $B$1$N " >/dev/tty
    reply=""
    read -r reply </dev/tty || reply=""
}

cleanup() {
    [ -z "$SPIN_PID" ] || kill "$SPIN_PID" 2>/dev/null || true
    [ "$ANIM" != 1 ] || printf '\033[?25h'
    [ -z "${tmp:-}" ] || rm -rf "$tmp"
}

make_tmp() {
    [ -z "${tmp:-}" ] || return 0
    tmp=$(mktemp -d)
}

# Tag our launcher points at, or nothing.
installed_tag() {
    [ -f "$bin_dir/levyc" ] || return 0
    sed -n "s|^exec \"$home_dir/versions/\([^/\"]*\)/levyc[.a-z]*\" .*|\1|p" "$bin_dir/levyc"
}

# Copy skill/levy from the source of tag $1 into the current project.
install_skill() {
    skills=${LEVY_SKILL_DIR:-$PWD/.agents/skills}
    target="$skills/levy"
    [ ! -L "$target" ] || die "$target is a symlink, leaving it alone"
    if [ -e "$target" ] && [ "$yes" != 1 ]; then
        has_tty || die "$target already exists; add --yes to replace it"
        ask "$target already exists. Replace it? [y/N]"
        case "$reply" in y|Y|yes) ;; *) say "skill left unchanged"; return 0 ;; esac
    fi

    make_tmp
    spin "downloading the agent skill ($1)" \
        fetch -o "$tmp/src.tar.gz" "https://github.com/$REPO/archive/refs/tags/$1.tar.gz" \
        || die "could not download the source for $1"
    # The top folder name depends on the tag, so read it from the archive.
    top=$(tar -tzf "$tmp/src.tar.gz" | sed -n '1s|/.*||p')
    mkdir -p "$tmp/src"
    tar -xzf "$tmp/src.tar.gz" -C "$tmp/src" "$top/skill/levy" \
        || die "$1 has no skill/levy folder"
    [ -f "$tmp/src/$top/skill/levy/SKILL.md" ] || die "$1 has no SKILL.md"

    mkdir -p "$skills"
    rm -rf "$target"
    mv "$tmp/src/$top/skill/levy" "$target"
    good "agent skill installed to $target"
}

uninstall() {
    if [ -z "$(installed_tag)" ] && [ ! -d "$home_dir/versions" ]; then
        say "nothing to uninstall in $home_dir"
        return 0
    fi
    if [ "$yes" != 1 ]; then
        has_tty || die "no terminal to confirm; add --yes"
        ask "remove Levy from $home_dir? [y/N]"
        case "$reply" in y|Y|yes) ;; *) say "cancelled"; return 0 ;; esac
    fi
    # Only delete the launcher if this installer wrote it.
    [ -z "$(installed_tag)" ] || rm -f "$bin_dir/levyc"
    rm -rf "$home_dir/versions"
    rmdir "$home_dir" 2>/dev/null || true
    good "uninstalled"
}

# ---- main -------------------------------------------------------------------

main() {
    action=""
    yes=0
    for arg in "$@"; do
        case "$arg" in
            --update) action=update ;;
            --reinstall) action=reinstall ;;
            --uninstall) action=uninstall ;;
            --skill) action=skill ;;
            -y|--yes) yes=1 ;;
            *) die "unknown option: $arg" ;;
        esac
    done

    home_dir=${LEVY_HOME:-$HOME/.levy}
    bin_dir=${LEVY_BIN_DIR:-$HOME/.local/bin}
    # Both paths end up in the launcher, so they must be absolute.
    case "$home_dir" in /*) ;; *) home_dir="$PWD/$home_dir" ;; esac

    tmp=""
    trap cleanup EXIT
    trap 'exit 1' INT TERM
    banner

    if [ "$action" = uninstall ]; then
        uninstall
        return 0
    fi

    need curl; need tar; need uname; need mktemp
    make_tmp

    tag=${LEVY_VERSION:-}
    # The skill should match the levyc that is already installed.
    if [ -z "$tag" ] && [ "$action" = skill ]; then
        tag=$(installed_tag)
    fi
    if [ -z "$tag" ]; then
        # /releases/latest redirects to /releases/tag/<tag>; no API rate limit.
        url=$(fetch -o /dev/null -w '%{url_effective}' "https://github.com/$REPO/releases/latest") \
            || die "could not reach GitHub"
        case "$url" in
            */releases/tag/*) tag=${url##*/releases/tag/} ;;
            *) die "no published release found" ;;
        esac
    fi
    case "$tag" in
        ""|.|..|*[!A-Za-z0-9._+-]*) die "unexpected tag name: $tag" ;;
    esac

    if [ "$action" = skill ]; then
        install_skill "$tag"
        return 0
    fi

    os=$(uname -s)
    arch=$(uname -m)
    case "$os/$arch" in
        Linux/x86_64|Linux/amd64)   platform=linux-x86_64 ;;
        Darwin/arm64)               platform=macos ;;
        MINGW*/x86_64|MSYS*/x86_64|CYGWIN*/x86_64) platform=windows-x86_64 ;;
        *) die "no prebuilt package for $os/$arch; build from source: cargo build --release -p levyc" ;;
    esac

    current=$(installed_tag)

    # A levyc from somewhere else (cargo install, manual copy) is left alone.
    other=$(command -v levyc 2>/dev/null || true)
    if [ -n "$other" ] && [ "$other" != "$bin_dir/levyc" ]; then
        warn "another levyc is on your PATH at $other"
    fi
    if [ -e "$bin_dir/levyc" ] && [ -z "$current" ] && [ "$yes" != 1 ]; then
        has_tty || die "$bin_dir/levyc was not made by this installer; add --yes to replace it"
        ask "$bin_dir/levyc was not made by this installer. Replace it? [y/N]"
        case "$reply" in y|Y|yes) ;; *) say "cancelled"; return 0 ;; esac
    fi

    if [ -n "$current" ]; then
        say "installed: $B$current$N, target: $B$tag$N"
        if [ -z "$action" ]; then
            if [ "$yes" != 1 ] && has_tty; then
                if [ "$current" = "$tag" ]; then
                    ask "[r]einstall, [s]kill for agents, [x] uninstall, or [c]ancel? (default c)"
                else
                    ask "[u]pdate to $tag, [r]einstall $current, [s]kill for agents, [x] uninstall, or [c]ancel? (default u)"
                    reply=${reply:-u}
                fi
                case "$reply" in
                    u|U) action=update ;;
                    r|R) action=reinstall ;;
                    s|S) install_skill "$current"; return 0 ;;
                    x|X) uninstall; return 0 ;;
                    *) say "cancelled"; return 0 ;;
                esac
            else
                action=update
            fi
        fi
        if [ "$action" = update ] && [ "$current" = "$tag" ]; then
            if [ -x "$home_dir/versions/$tag/levyc" ] || [ -x "$home_dir/versions/$tag/levyc.exe" ]; then
                good "already up to date"
                return 0
            fi
        fi
        if [ "$action" = reinstall ]; then
            tag=${LEVY_VERSION:-$current}
        fi
    fi

    name="levyc-$platform"
    asset="$name.tar.gz"
    dest="$home_dir/versions/$tag"

    spin "downloading $tag ($platform)" \
        fetch -o "$tmp/$asset" "https://github.com/$REPO/releases/download/$tag/$asset" \
        || die "download failed: $asset for $tag"

    # Verify against the SHA-256 that GitHub publishes for the asset.
    want=$(fetch "https://api.github.com/repos/$REPO/releases/tags/$tag" 2>/dev/null \
        | tr ',' '\n' \
        | awk -v a="\"$asset\"" '
            /"name":/ { hit = index($0, a) > 0 }
            hit && /"digest":/ && match($0, /sha256:[0-9a-f]+/) {
                print substr($0, RSTART + 7, RLENGTH - 7); exit }') || want=""
    got=""
    if command -v sha256sum >/dev/null 2>&1; then
        got=$(sha256sum "$tmp/$asset" | awk '{print $1}')
    elif command -v shasum >/dev/null 2>&1; then
        got=$(shasum -a 256 "$tmp/$asset" | awk '{print $1}')
    fi
    if [ -n "$want" ] && [ -n "$got" ]; then
        [ "$want" = "$got" ] || die "checksum mismatch, refusing to install"
        good "checksum ok"
    else
        warn "checksum could not be verified"
    fi

    spin "unpacking" tar -xzf "$tmp/$asset" -C "$tmp" || die "could not unpack $asset"
    exe=levyc
    [ "$platform" = windows-x86_64 ] && exe=levyc.exe
    [ -f "$tmp/$name/$exe" ] || die "archive has no $exe"

    mkdir -p "$home_dir/versions" "$bin_dir"
    rm -rf "$dest"
    mv "$tmp/$name" "$dest"

    # A launcher instead of a symlink, so levyc always finds the std/ and
    # runtime/ folders that sit next to the real binary.
    rm -f "$bin_dir/levyc"
    printf '#!/bin/sh\nexec "%s" "$@"\n' "$dest/$exe" > "$bin_dir/levyc"
    chmod +x "$bin_dir/levyc" "$dest/$exe"

    # Drop the version we just replaced.
    if [ -n "$current" ] && [ "$current" != "$tag" ]; then
        case "$current" in .|..) ;; *) rm -rf "$home_dir/versions/$current" ;; esac
    fi

    good "installed $B$tag$N to $dest"
    case ":$PATH:" in
        *":$bin_dir:"*) ;;
        *) say "add this to your shell profile: ${B}export PATH=\"$bin_dir:\$PATH\"$N" ;;
    esac
    command -v cc >/dev/null 2>&1 || command -v gcc >/dev/null 2>&1 \
        || command -v clang >/dev/null 2>&1 || command -v tcc >/dev/null 2>&1 \
        || warn "no C compiler found; levyc needs tcc, cc, gcc or clang"

    if [ "$yes" != 1 ] && has_tty; then
        ask "add the Levy agent skill to $PWD? [y/N]"
        case "$reply" in y|Y|yes) install_skill "$tag" ;; esac
    else
        say "for the agent skill, run the installer with --skill inside your project"
    fi
}

setup_ui
main "$@"