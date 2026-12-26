#!/bin/sh
# Installs Monodrive on Linux for this user, from a release on GitHub:
#
#   curl -fsSL https://monodrive.app/install.sh | sh
#
# Running it again updates Monodrive. Options go after `sh -s --`:
#
#   --nightly          the newest release, nightlies included
#   --blood            the newest Monodrive Blood Alpha pre-release, installed as
#                      monodrive-blood beside Monodrive
#   --version <ver>    one release, like 0.1.0 or 0.1.0-nightly.20261209.217
#   --uninstall        removes Monodrive, or with --blood, Monodrive Blood
#
# It checks the tarball against the release's checksum, then runs the tarball's
# own install, which puts Monodrive in ~/.local without root. PREFIX and
# XDG_DATA_HOME move it. On Fedora it installs the release's .rpm with dnf
# instead, which brings the libraries Monodrive needs, unless a copy is already
# in ~/.local or PREFIX asks for one.
#
# Everything runs from main, at the end, so a download cut short runs nothing.

set -eu

repo=codemode-studio/monodrive
command="curl -fsSL https://monodrive.app/install.sh | sh"

fail() {
  echo "install.sh: $*" >&2
  exit 1
}

# The lookups skip GitHub's API, which allows 60 an hour per address.
newest_release() {
  curl -fsSL "https://github.com/$repo/releases.atom" 2>/dev/null |
    grep -o '/releases/tag/v[^"<]*' | grep -v -- '-blood' | head -n 1 | sed 's|.*/tag/v||'
}

newest_blood_release() {
  curl -fsSL "https://github.com/$repo/releases.atom" 2>/dev/null |
    grep -o '/releases/tag/v[^"<]*' | grep -- '-blood' | head -n 1 | sed 's|.*/tag/v||'
}

# The command that runs dnf as root on Fedora, or nothing elsewhere.
fedora_dnf() {
  [ -r /etc/os-release ] || return 0
  (
    . /etc/os-release
    case " ${ID:-} ${ID_LIKE:-} " in *" fedora "*) ;; *) exit 1 ;; esac
  ) || return 0
  command -v dnf >/dev/null || return 0
  if [ "$(id -u)" = 0 ]; then
    echo dnf
  elif command -v sudo >/dev/null; then
    echo "sudo dnf"
  fi
}

main_install() {
  [ -f "$1" ] ||
    curl -fsSL -o "$1" "https://raw.githubusercontent.com/$repo/main/packaging/linux/install" ||
    fail "couldn't download Monodrive's installer."
}

# Removes what the tarball's install put in ~/.local, with the installer on
# main. A prefix in $1 removes the copy there instead.
uninstall_copy() {
  main_install "$tmp/install"
  if [ "$channel" = blood ]; then
    bash "$tmp/install" --uninstall --blood
  else
    env ${1:+PREFIX="$1"} bash "$tmp/install" --uninstall
  fi
}

asset_prefix() {
  case $version in
    *-blood*) echo Monodrive-Blood ;;
    *) echo Monodrive ;;
  esac
}

install_tarball() {
  bin=$user_bin
  installed=$("$bin" --version 2>/dev/null || true)
  if [ "$installed" = "Monodrive $version" ]; then
    echo "Monodrive $version is already installed at $bin."
    exit 0
  fi
  name=$(asset_prefix)-$version-$arch-linux
  fetch "$name.tar.gz" || fail "couldn't download the checksum of $name.tar.gz."
  tar -xzf "$tmp/$name.tar.gz" -C "$tmp"
  top=$(tar -tzf "$tmp/$name.tar.gz" | head -n 1 | cut -d / -f 1)
  # Blood's first releases carry an install that replaces Monodrive.
  if [ "$channel" = blood ]; then
    rm "$tmp/$top/install"
    main_install "$tmp/$top/install"
  fi
  bash "$tmp/$top/install" || exit 1
  # Older releases' install reports success even when the binary can't start.
  "$bin" --version >/dev/null 2>&1 ||
    fail "Monodrive is installed at $bin but can't start: install the library named above with your package manager."
}

install_rpm() {
  bin=/usr/bin/monodrive
  installed=$("$bin" --version 2>/dev/null || true)
  $dnf install -y "$tmp/$rpm" || fail "dnf couldn't install $rpm."
}

# Downloads one of the release's files into $tmp and checks it against the
# checksum beside it. Fails without the checksum, so a release without the
# file downloads nothing.
fetch() {
  url=https://github.com/$repo/releases/download/v$version/$1
  curl -fsSL -o "$tmp/$1.sha256" "$url.sha256" 2>/dev/null || return 1
  echo "Downloading Monodrive $version for $arch..."
  curl -fL --progress-bar -o "$tmp/$1" "$url" || fail "couldn't download $url."
  expected=$(cut -d " " -f 1 "$tmp/$1.sha256")
  actual=$(sha256 "$tmp/$1")
  [ "$actual" = "$expected" ] || fail "the download's checksum is $actual, but the release says $expected. Nothing was installed."
  echo "Checksum verified."
}

sha256() {
  if command -v sha256sum >/dev/null; then
    sha256sum "$1" | cut -d " " -f 1
  elif command -v shasum >/dev/null; then
    shasum -a 256 "$1" | cut -d " " -f 1
  else
    fail "needs sha256sum or shasum to check the download."
  fi
}

main() {
  channel=stable
  version=
  pinned=false
  uninstall=false
  while [ $# -gt 0 ]; do
    case $1 in
      --nightly) channel=nightly ;;
      --blood) channel=blood ;;
      --version)
        [ $# -ge 2 ] || fail "--version needs a version, like 0.1.0."
        version=${2#v}
        pinned=true
        shift
        ;;
      --uninstall) uninstall=true ;;
      *) fail "unknown option $1. Use --nightly, --blood, --version <version> or --uninstall." ;;
    esac
    shift
  done

  case $(uname -s) in
    Linux) ;;
    Darwin) fail "this installs Monodrive on Linux. For macOS, download the .dmg from https://monodrive.app/download." ;;
    *) fail "Monodrive runs on Linux and macOS, not $(uname -s)." ;;
  esac
  case $(uname -m) in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *) fail "Monodrive is built for x86_64 and ARM64 Linux, not $(uname -m)." ;;
  esac
  command -v curl >/dev/null || fail "needs curl."
  command -v bash >/dev/null || fail "needs bash to run Monodrive's installer."

  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  trap 'exit 130' INT TERM

  case $version in
    *-blood*) channel=blood ;;
    ?*) channel=stable ;;
  esac
  app=monodrive
  title=Monodrive
  dnf=$(fedora_dnf)
  if [ "$channel" = blood ]; then
    app=monodrive-blood
    title="Monodrive Blood"
    command="$command -s -- --blood"
    dnf=
  fi

  if [ "$uninstall" = true ]; then
    if [ "$channel" != blood ] && command -v rpm >/dev/null && rpm -q monodrive >/dev/null 2>&1; then
      [ -n "$dnf" ] || fail "needs root to remove the monodrive package. Run: sudo dnf remove monodrive"
      $dnf remove -y monodrive
      # Gives Show in Folder back if the package's binary answered it.
      uninstall_copy /usr >/dev/null
    fi
    uninstall_copy
    return
  fi

  if [ -z "$version" ]; then
    if [ "$channel" = stable ]; then
      latest=$(curl -fsSIL "https://github.com/$repo/releases/latest") ||
        fail "couldn't reach GitHub. Check your connection, or pass --version."
      version=$(printf '%s\n' "$latest" | sed -n 's|^[Ll]ocation: .*/releases/tag/v\([^[:space:]]*\).*|\1|p')
      # GitHub sends this to the list of releases until there's a stable one.
      [ -n "$version" ] || channel=nightly
    fi
    if [ "$channel" = nightly ]; then
      version=$(newest_release)
    elif [ "$channel" = blood ]; then
      version=$(newest_blood_release)
    fi
    [ -n "$version" ] || fail "couldn't find Monodrive's newest release on GitHub. Check your connection, or pass --version."
  fi

  user_bin=${PREFIX:-$HOME/.local}/bin/$app
  if [ -e "$user_bin" ] || [ -n "${PREFIX:-}" ]; then
    dnf=
  fi
  if [ -n "$dnf" ] && [ "$(/usr/bin/monodrive --version 2>/dev/null || true)" = "Monodrive $version" ]; then
    echo "Monodrive $version is already installed at /usr/bin/monodrive."
    return
  fi
  packaged=false
  if [ -n "$dnf" ] && rpm -q monodrive >/dev/null 2>&1; then
    packaged=true
  fi
  rpm=$(asset_prefix)-$version-$arch.rpm
  if [ -n "$dnf" ] && fetch "$rpm"; then
    if [ "$dnf" = dnf ] || sudo -v; then
      install_rpm
    elif [ "$packaged" = true ]; then
      fail "needs sudo to update the monodrive package."
    else
      echo "Without sudo, installing in ~/.local instead."
      install_tarball
    fi
  elif [ "$packaged" = true ]; then
    fail "couldn't download the checksum of $rpm."
  else
    install_tarball
  fi

  if [ -n "$installed" ]; then
    echo "Replaced $installed. Quit and reopen $title if it's running."
  fi
  echo
  echo "Open $title from your apps, or run $app in a terminal."
  dir=$(dirname "$bin")
  case :$PATH: in
    *":$dir:"*) ;;
    *)
      case $dir in "$HOME"/*) dir=\~/"${dir#"$HOME"/}" ;; esac
      echo "$dir isn't on your PATH yet; log out and back in, or add it to your shell's profile."
      ;;
  esac
  if [ "$pinned" = true ]; then
    echo "To update to the newest release: $command"
  else
    echo "To update, run the same command again."
  fi
  if [ "$channel" = blood ]; then
    echo "To uninstall: $command --uninstall"
  else
    echo "To uninstall: $command -s -- --uninstall"
  fi
}

main "$@"
