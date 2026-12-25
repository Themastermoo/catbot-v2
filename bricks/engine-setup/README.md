# engine-setup

**Job:** install AI programs and sign them in without a terminal. It keeps no list of AIs and no state.

- `install`: the maker's own line (`runnable` checks its kind). `download`: a pinned file, checked against its SHA-256
  before it is used, unpacked so that nothing can climb out, then put in place.
- `pinned`: the versions Catbot downloads (Antigravity, Muse Code). `Registry::latest`: what the ACP registry lists now.
  Catbot never installs a version whose checksum it doesn't know.
- `sign_in`: a program's own login command. Gives the page and any code, then reads the program to its end.
- `deliver_callback`: a finished sign-in's address, pasted from another device.
- `OpenRouterLogIn`: OpenRouter's page, and the key it gives.

Tables: none. Remove it from `engine-hub`, then delete the folder.
