#!/usr/bin/env bash
# The release disk image: what it holds, and how scripts look inside it.
# Sparkle installs updates from the same image people download, copying the
# app out and skipping hidden items and top-level symlinks such as the
# Applications link.

RELEASE_VOLUME_NAME="Ottam"
# Finder's window layout and its background, made by
# scripts/layout-disk-image.sh; relative to the repository root.
RELEASE_DISK_IMAGE_LAYOUT="app/Packaging/DiskImage"

# Runs a command, showing its output only when it fails; diskutil prints
# progress on stderr.
release_quietly() {
  local output
  output="$("$@" 2>&1)" || { echo "$output" >&2; return 1; }
}

# Adds what sits beside Ottam.app in every image to the folder $1, from the
# repository at $2. diskutil drops .DS_Store and .fseventsd from an image made
# from a folder, so release_create_disk_image adds those on the mounted image.
release_stage_disk_image() {
  ln -s /Applications "$1/Applications"
  mkdir "$1/.background"
  cp "$2/$RELEASE_DISK_IMAGE_LAYOUT/background.tiff" "$1/.background/background.tiff"
}

# Leaves the mounted volume $1's .fseventsd holding only an empty no_log, which
# tells fseventsd to keep no log on that volume.
release_disable_fsevents_log() {
  mkdir -p "$1/.fseventsd" &&
    find "$1/.fseventsd" -mindepth 1 -maxdepth 1 ! -name no_log -exec rm -rf {} + &&
    : > "$1/.fseventsd/no_log"
}

# Mounts the writable image $1 at $2, runs the rest of the arguments, and
# ejects it; fails if the command or the eject does.
release_with_writable_image() {
  local raw="$1" mount="$2" status=0
  shift 2
  mkdir -p "$mount" || return 1
  release_quietly diskutil image attach --nobrowse --mountPoint "$mount" "$raw" || return 1
  "$@" || status=1
  release_detach_disk_image "$mount"
  [ ! -d "$mount" ] || { echo "Couldn't eject $mount." >&2; return 1; }
  return "$status"
}

# Copies the layout committed in the repository at $1 into the mounted image $2.
release_add_disk_image_layout() {
  cp "$1/$RELEASE_DISK_IMAGE_LAYOUT/DS_Store" "$2/.DS_Store" &&
    release_disable_fsevents_log "$2"
}

# Builds the release image at $2 from a folder ($1) holding Ottam.app, with the
# layout committed in the repository at $3. The layout goes into a writable
# image that is then compressed (APFS, lzfse, as Sparkle recommends).
# fseventsd reads no_log when a volume mounts, so the first mount can still
# leave a log at its eject; a second mount, which reads no_log, removes it.
release_create_disk_image() {
  local root="$1" output="$2" repo="$3" raw="$2.raw.dmg" mount="$2.mount"
  release_stage_disk_image "$root" "$repo" || return 1
  release_quietly diskutil image create from --format RAW --volumeName "$RELEASE_VOLUME_NAME" \
    "$root" "$raw" || return 1
  release_with_writable_image "$raw" "$mount" release_add_disk_image_layout "$repo" "$mount" ||
    return 1
  release_with_writable_image "$raw" "$mount" release_disable_fsevents_log "$mount" || return 1
  release_quietly diskutil image create from --format ULFO "$raw" "$output" || return 1
  rm -f "$raw"
}

# Prints the image's top level as `name` or `name -> target`, sorted.
release_disk_image_layout() {
  local entry
  for entry in "$1"/* "$1"/.[!.]* "$1"/..?*; do
    [ -e "$entry" ] || [ -L "$entry" ] || continue
    if [ -L "$entry" ]; then
      echo "$(basename "$entry") -> $(readlink "$entry")"
    else
      basename "$entry"
    fi
  done | LC_ALL=C sort
}

# Checks a mounted image ($1) holds exactly Ottam.app, the Applications link,
# the layout committed in the repository at $2, and an fseventsd folder that
# disables its log; prints what's wrong.
release_check_disk_image() {
  local layout expected
  layout="$(release_disk_image_layout "$1")"
  expected="$(printf '%s\n' .DS_Store .background .fseventsd "Applications -> /Applications" Ottam.app)"
  if [ "$layout" != "$expected" ]; then
    echo "the disk image should hold Ottam.app, an Applications link, and its layout, not:"
    echo "$layout"
    return 1
  fi
  if [ "$(release_disk_image_layout "$1/.fseventsd")" != no_log ] ||
      [ ! -f "$1/.fseventsd/no_log" ] || [ -s "$1/.fseventsd/no_log" ]; then
    echo "the disk image's .fseventsd should hold only an empty no_log, not:"
    release_disk_image_layout "$1/.fseventsd"
    return 1
  fi
  if ! cmp -s "$1/.DS_Store" "$2/$RELEASE_DISK_IMAGE_LAYOUT/DS_Store" ||
      ! cmp -s "$1/.background/background.tiff" "$2/$RELEASE_DISK_IMAGE_LAYOUT/background.tiff"; then
    echo "the disk image's window layout isn't the one in $RELEASE_DISK_IMAGE_LAYOUT"
    return 1
  fi
}

# Mounts the image read-only at the given path, out of Finder's sight.
# macOS 26's diskutil refuses a mount point that doesn't exist; 27 makes it.
release_attach_disk_image() {
  mkdir -p "$2" || return 1
  diskutil image attach --readOnly --nobrowse --mountPoint "$2" "$1" >/dev/null
}

# Ejects the image mounted at $1, forcing it if needed, then removes the
# mount point, which stays if the eject failed; never fails.
release_detach_disk_image() {
  [ -d "$1" ] || return 0
  if diskutil eject "$1" >/dev/null 2>&1 || diskutil eject force "$1" >/dev/null 2>&1; then
    rmdir "$1" 2>/dev/null || true
  fi
}
