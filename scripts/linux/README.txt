Catbot V2 (Linux x86-64)
========================

System requirements
-------------------
- Linux x86-64, tested minimum: Ubuntu 24.04 / glibc 2.39 or newer.
- WebKitGTK 4.1 for the desktop window. On Ubuntu, Kubuntu, Mint, and
  Debian, install it if it is not already on your computer:

    sudo apt install libwebkit2gtk-4.1-0

Install (per user, no sudo needed)
----------------------------------
Open a terminal in this folder (as your normal user, not root) and run:

  ./install.sh

This copies Catbot V2 to ~/.local/lib/catbot-v2, links the binaries into
~/.local/bin (when those names are free), installs icons, and adds Catbot V2
to your application menu (and Desktop, if you have a Desktop folder). After
installing, you can delete this download folder.

Restore an earlier snapshot (offline recovery)
----------------------------------------------
`go-back.sh` restores an earlier app snapshot created by Catbot V2's built-in
updater (Settings -> Updates & Recovery); a saved snapshot must already exist.
Quit Catbot V2 first, then run:

  ~/.local/lib/catbot-v2/go-back.sh

Uninstall
---------
Run either:

  ./install.sh --uninstall
  ~/.local/lib/catbot-v2/install.sh --uninstall

This removes the app binaries, icons, and shortcuts installed by this bundle.
Your chats, bots, and settings in ~/.local/share/catbot-v2 are left untouched.
