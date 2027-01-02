#!/bin/sh
# Levy installer: downloads the latest release of levyc for this platform.
#   curl -fsSL https://raw.githubusercontent.com/Darknessking13/levy/HEAD/install.sh | sh
# If Levy is already installed it asks what to do. To skip the question:
#   ... | sh -s -- --update | --reinstall | --uninstall [--yes]
# Options (environment variables):
#   LEVY_VERSION  tag to install (default: latest release)
#   LEVY_HOME     install root   (default: ~/.levy)
#   LEVY_BIN_DIR  launcher dir   (default: ~/.local/bin)
set -eu

REPO="Darknessking13/levy"

say() { printf '%s\n' "levy: $*"; }
die() { printf '%s\n' "levy: error: $*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || die "'$1' is required"; }
fetch() { curl -fsSL --retry 3 "$@"; }

# Read one answer from the terminal. With "curl | sh", stdin is the script
# itself, so the answer has to come from /dev/tty.
has_tty() { (: </dev/tty) 2>/dev/null; }
ask() {
    printf '%s' "levy: $1 " >/dev/tty
    reply=""
    read -r reply </dev/tty || reply=""
}

# Tag our launcher points at, or nothing.
installed_tag() {
    [ -f "$bin_dir/levyc" ] || return 0
    sed -n "s|^exec \"$home_dir/versions/\([^/\"]*\)/levyc[.a-z]*\" .*|\1|p" "$bin_dir/levyc"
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
    say "uninstalled"
}

main() {
    action=""
    yes=0
    for arg in "$@"; do
        case "$arg" in
            --update) action=update ;;
            --reinstall) action=reinstall ;;
            --uninstall) action=uninstall ;;
            -y|--yes) yes=1 ;;
            *) die "unknown option: $arg" ;;
        esac
    done

    home_dir=${LEVY_HOME:-$HOME/.levy}
    bin_dir=${LEVY_BIN_DIR:-$HOME/.local/bin}
    # Both paths end up in the launcher, so they must be absolute.
    case "$home_dir" in /*) ;; *) home_dir="$PWD/$home_dir" ;; esac

    if [ "$action" = uninstall ]; then
        uninstall
        return 0
    fi

    need curl; need tar; need uname; need mktemp

    os=$(uname -s)
    arch=$(uname -m)
    case "$os/$arch" in
        Linux/x86_64|Linux/amd64)   platform=linux-x86_64 ;;
        Darwin/arm64)               platform=macos ;;
        MINGW*/x86_64|MSYS*/x86_64|CYGWIN*/x86_64) platform=windows-x86_64 ;;
        *) die "no prebuilt package for $os/$arch; build from source: cargo build --release -p levyc" ;;
    esac

    tag=${LEVY_VERSION:-}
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

    name="levyc-$platform"
    asset="$name.tar.gz"
    dest="$home_dir/versions/$tag"
    current=$(installed_tag)

    # A levyc from somewhere else (cargo install, manual copy) is left alone.
    other=$(command -v levyc 2>/dev/null || true)
    if [ -n "$other" ] && [ "$other" != "$bin_dir/levyc" ]; then
        say "note: another levyc is on your PATH at $other"
    fi
    if [ -e "$bin_dir/levyc" ] && [ -z "$current" ]; then
        [ "$yes" = 1 ] || {
            has_tty || die "$bin_dir/levyc was not made by this installer; add --yes to replace it"
            ask "$bin_dir/levyc was not made by this installer. Replace it? [y/N]"
            case "$reply" in y|Y|yes) ;; *) say "cancelled"; return 0 ;; esac
        }
    fi

    if [ -n "$current" ]; then
        say "installed: $current, target: $tag"
        if [ -z "$action" ]; then
            if [ "$yes" != 1 ] && has_tty; then
                if [ "$current" = "$tag" ]; then
                    ask "[r]einstall, [x] uninstall, or [c]ancel? (default c)"
                else
                    ask "[u]pdate to $tag, [r]einstall $current, [x] uninstall, or [c]ancel? (default u)"
                    reply=${reply:-u}
                fi
                case "$reply" in
                    u|U) action=update ;;
                    r|R) action=reinstall ;;
                    x|X) uninstall; return 0 ;;
                    *) say "cancelled"; return 0 ;;
                esac
            else
                action=update
            fi
        fi
        if [ "$action" = update ] && [ "$current" = "$tag" ] && [ -x "$dest/levyc" -o -x "$dest/levyc.exe" ]; then
            say "already up to date"
            return 0
        fi
        if [ "$action" = reinstall ]; then
            tag=${LEVY_VERSION:-$current}
            dest="$home_dir/versions/$tag"
        fi
    fi

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 1' INT TERM

    say "downloading $tag ($platform)"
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
        say "checksum ok"
    else
        say "warning: checksum could not be verified"
    fi

    tar -xzf "$tmp/$asset" -C "$tmp"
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

    say "installed $tag to $dest"
    case ":$PATH:" in
        *":$bin_dir:"*) ;;
        *) say "add this to your shell profile: export PATH=\"$bin_dir:\$PATH\"" ;;
    esac
    command -v cc >/dev/null 2>&1 || command -v gcc >/dev/null 2>&1 \
        || command -v clang >/dev/null 2>&1 || command -v tcc >/dev/null 2>&1 \
        || say "warning: no C compiler found; levyc needs tcc, cc, gcc or clang"
}

main "$@"