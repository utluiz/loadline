# Maven Central

One artifact, published by the Release workflow from `sdk/java`:

| Artifact | Contains |
|---|---|
| `io.github.utluiz:loadline` | The JVM SDK in one jar with no dependencies: the client, the servlet filter and the Spring Boot auto-configuration. With it, as Maven Central requires, a sources jar, a Javadoc jar and a signature for each file |

The `loadline` binary is not in it. A JVM service gets the binary the way
every other service does: the container image, the install script, Homebrew.

## What the artifact page shows

Everything comes from `sdk/java/pom.xml`:

- **Name**: loadline
- **Description**: "Overload protection for JVM services: finds the load a
  process can carry, holds it there, and tells the autoscaler how full it is"
- **Licence**: MIT
- **Home page, source control, issues**: the GitHub repository
- **Developers**: "The loadline maintainers", with the contact address
- **Snippets** for Maven, Gradle and the other build tools: generated from
  the coordinates

Maven Central shows no README. The page links to the repository, where
[`sdk/java/README.md`](../../sdk/java/README.md) is what people read. The
Javadoc jar is served by `javadoc.io` without anything being set up:
`https://javadoc.io/doc/io.github.utluiz/loadline`.

## One-time setup

1. Sign in to `https://central.sonatype.com` with the GitHub account that
   owns the repository. That sign-in verifies the namespace
   `io.github.<account>`, which is the `groupId` in `sdk/java/pom.xml`. For
   an organization, add the namespace `io.github.<organization>` by hand;
   the site asks for a temporary public repository of a name it gives you, as
   proof.
2. Create the key that signs releases, with an expiry, and publish its
   public half where Maven Central looks for it:

   ```bash
   gpg --quick-generate-key "The loadline maintainers <maintainers@example.invalid>" rsa4096 sign 2y
   ```

   ```bash
   gpg --keyserver keyserver.ubuntu.com --send-keys <fingerprint>
   ```

3. On `central.sonatype.com`, generate a user token (Account > Generate User
   Token). Store, in the repository's `release` environment:

   | Secret | |
   |---|---|
   | `MAVEN_CENTRAL_USERNAME`, `MAVEN_CENTRAL_PASSWORD` | The two halves of the user token |
   | `MAVEN_GPG_PRIVATE_KEY` | `gpg --armor --export-secret-keys <fingerprint>` |
   | `MAVEN_GPG_PASSPHRASE` | The passphrase of that key |

   and set the variable `PUBLISH_MAVEN=true`.

Unlike npm and crates.io, Maven Central has no publishing without a stored
secret, so the token and the key stay. Renew the key before it expires, and
publish the renewed public half again.

A version that has been published cannot be changed or removed. The
workflow waits until Maven Central has checked the upload and published it,
and fails if it was turned down, with the reason in its log. See
[releasing](../releasing.md).
