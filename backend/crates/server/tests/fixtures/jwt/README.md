# JWT test keys

Throw-away key pairs used only by the authentication tests (`src/auth/jwt.rs`,
`tests/auth_external.rs`). They were generated with `openssl genpkey` for this purpose, protect
nothing and must never be configured on a real server.

| file | algorithm |
|---|---|
| `rsa.pem` / `rsa.pub.pem` | RS256 (RSA 2048, PKCS#8 / SPKI) |
| `ec.pem` / `ec.pub.pem` | ES256 (P-256, PKCS#8 / SPKI) |
| `ed.pem` / `ed.pub.pem` | EdDSA (Ed25519, PKCS#8 / SPKI) |
| `ed2.pem` | a second Ed25519 key that is *not* trusted (wrong-key tests) |
