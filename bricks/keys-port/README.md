# keys-port

**Job:** the contract for keeping sign-in keys at home. A trait, the masking rule for pages, and a stand-in for tests.

- **Provides:** `keys.store/v1` (`KeyStorePort`). `key-box` implements it with a file; a desktop keychain can implement it too.
- **Used by:** `mcp-client`, `composio-client`, `email-box`, `secret-broker`.
- **Tables:** none.
- **Remove it:** remove the bricks above first.
