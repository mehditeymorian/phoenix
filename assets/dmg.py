# Layout of the disk image, read by dmgbuild (see tools/dmg).
# There is no background picture, so the window follows the light or dark appearance of the Mac.
files = ["dist/Phoenix.app"]
symlinks = {"Applications": "/Applications"}
icon = "assets/AppIcon.icns"
window_rect = ((240, 240), (560, 340))
icon_size = 128
text_size = 13
icon_locations = {"Phoenix.app": (160, 150), "Applications": (400, 150)}
