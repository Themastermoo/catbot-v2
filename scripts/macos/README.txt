Catbot V2 for macOS (unsigned pre-release)
==========================================

Install / Update
----------------
1. Unzip the archive and drag "Catbot V2.app" into your Applications folder.
   To update later, replace "Catbot V2.app" with the newer copy — your user data
   is stored separately and is never touched by an install or update.

First Launch (unsigned build)
-----------------------------
This pre-release is ad-hoc signed only (not Apple notarized). On first launch:
- Right-click (or Control-click) "Catbot V2.app" and choose Open, then click Open.
- On macOS Sequoia (15) or newer, if macOS still blocks it: open
  System Settings -> Privacy & Security, scroll down to the Catbot V2 notice,
  and click "Open Anyway".

Where Your Data Lives
---------------------
All chats, bots, settings, and keys are stored in:
  ~/Library/Application Support/catbot-v2

You can override this path with the CATBOT_V2_HOME environment variable.
Removing or replacing "Catbot V2.app" will not delete your data folder.

CLI & Offline Rollback
----------------------
Inside "Catbot V2.app/Contents/MacOS/" you will also find:
- catbot-cli       (command-line interface)
- catbot-rollback  (offline snapshot restore tool)
