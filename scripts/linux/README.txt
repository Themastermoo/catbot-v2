Catbot V2 (Linux x86-64)
========================

Install (per user, no sudo needed)
----------------------------------
Open a terminal in this folder and run:

  ./install.sh

This copies Catbot V2 to ~/.local/lib/catbot-v2, links the binaries into
~/.local/bin, installs icons, and adds Catbot V2 to your application menu
(and Desktop, if you have a Desktop folder). After installing, you can
delete this download folder.

WebKitGTK requirement
---------------------
Catbot V2 uses WebKitGTK 4.1 for its desktop window. On Ubuntu, Kubuntu,
Mint, and Debian, install it if it is not already on your computer:

  sudo apt install libwebkit2gtk-4.1-0

Restore an earlier snapshot (offline recovery)
----------------------------------------------
Quit Catbot V2 first, then run:

  ~/.local/lib/catbot-v2/go-back.sh

Uninstall
---------
Run either:

  ./install.sh --uninstall
  ~/.local/lib/catbot-v2/install.sh --uninstall

This removes the app binaries, icons, and shortcuts. Your chats, bots,
and settings in ~/.local/share/catbot-v2 are left untouched.
