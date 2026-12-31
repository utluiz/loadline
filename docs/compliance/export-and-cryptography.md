# Export and cryptography

Facts about cryptography in loadline, for export-control and procurement questionnaires. This is the maintainers' understanding of the software. It is not a legal classification.

## Facts

- **loadline implements no cryptography.** There is no encryption or decryption, no key exchange, no digital signature, no message authentication and no cryptographic hashing in its source code.
- **loadline bundles no cryptographic library.** `Cargo.lock` contains no TLS or cryptography crate: not ring, rustls, aws-lc, OpenSSL bindings, native-tls, or any of the RustCrypto crates such as sha2. `deny.toml` bans these crates, so a pull request that brings one in fails CI.
- **No TLS.** The proxy accepts plain HTTP/1.1 and forwards plain HTTP/1.1 to the service on `127.0.0.1`. It does not terminate TLS and has no TLS client. The admin endpoint is plain HTTP. The SDK socket is an unencrypted Unix domain socket on the same host. StatsD output is plain UDP.
- **The Node.js SDK has no third-party dependencies** and does not use Node's `crypto` or `tls` modules. It can limit requests on an HTTPS server that the service itself creates. The TLS in that case is done by Node.js, as configured by the service, not by loadline.
- **Hash maps.** The Rust standard library seeds its hash maps from the operating system's random number source and uses SipHash to place keys in buckets. That is internal bookkeeping. loadline does not use it to protect or authenticate data.

The release binaries therefore contain no encryption functionality written or bundled by the project. The npm platform packages and the container image carry the same binary. The image is built from `scratch` and contains no other software.

## Release signatures and checksums

Release artifacts come with SHA-256 checksums and with build provenance attestations, which are signatures. They are produced by GitHub's and npm's infrastructure when a release is built, and checked with `sha256sum`, `gh` and `npm`. The JVM SDK's files on Maven Central are signed with OpenPGP by a build plugin in the release workflow, and checked with `gpg`. None of that code is part of loadline or shipped in it. The JVM SDK, like the Node.js SDK, contains no cryptography and uses none: it talks to the agent over a Unix socket on the same host.

## Classification

The project has not obtained an export classification from any authority, and none has been prepared by counsel. The maintainers make no claim about an Export Control Classification Number under the US Export Administration Regulations, in either direction: they do not assert that ECCN 5D002 applies, and they do not assert that it does not. The one statement offered is the factual one above, that no cryptography is implemented or bundled.

If you redistribute loadline and need a classification, make that determination with your own advisers.

## Checking this yourself

```sh
mise run deny                       # fails if a banned cryptography crate is in the dependency tree
grep '^name = ' Cargo.lock          # every crate the lockfile knows, for any platform
```

[THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md) lists the crates that end up in the binary.
