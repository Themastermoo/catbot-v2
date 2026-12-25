# key-box

**Job:** keeps sign-in keys in one file that only this user can read.

- **Provides:** `keys.store/v1` from `keys-port`.
- **Keeps:** the file it is given (the host gives `<home>/secrets/connections.json`), mode 0600, in a folder with mode 0700. Written whole to a new file, then moved into place. A file that does not read as keys is never written over.
- **Tables:** none.
- **Remove it:** give the bricks another `KeyStorePort`. Delete the file to forget the keys.
