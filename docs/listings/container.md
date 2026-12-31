# Container image

`ghcr.io/<owner>/loadline`, for `linux/amd64` and `linux/arm64`, built by the
Release workflow from the binaries of the GitHub release.

The image is `FROM scratch`: it contains the static binary at `/loadline`,
the licence files under `/licenses`, and nothing else. No shell, no package
manager, no libc, so there is nothing in it to patch. It runs as user 65532.

Tags: the exact version (`0.2.0`), the minor (`0.2`), and `latest`. A
pre-release gets only its exact version.

It is used in two ways:

```dockerfile
# Copy the binary into your own image (the usual way).
COPY --from=ghcr.io/<owner>/loadline:0.2 /loadline /usr/local/bin/loadline
```

```yaml
# Or run it as a sidecar.
image: ghcr.io/<owner>/loadline:0.2
args: ["agent", "--listen", "8080", "--upstream", "3000"]
```

## What the package page shows

GitHub takes it from the image's labels (`Dockerfile`):

| Label | |
|---|---|
| `org.opencontainers.image.title` | loadline |
| `org.opencontainers.image.description` | the one-sentence description |
| `org.opencontainers.image.source` | the repository; this is what links the package to it and shows its README |
| `org.opencontainers.image.licenses` | Apache-2.0 |
| `org.opencontainers.image.version`, `.revision` | set at release time |

The image has a build provenance attestation, stored in the registry:

```bash
gh attestation verify oci://ghcr.io/<owner>/loadline:0.2.0 --repo <owner>/loadline
```

## One-time setup

After the first release, the package exists but is private. Open it
(repository page > Packages > loadline > Package settings) and:

1. **Change visibility** to public.
2. Under **Manage Actions access**, check that the repository has write
   access (it does when the package was created by its workflow).

## Docker Hub (optional)

Set the variable `DOCKERHUB_IMAGE=<namespace>/loadline` and the secrets
`DOCKERHUB_USERNAME` and `DOCKERHUB_TOKEN` (an access token with read and
write scope) in the `release` environment. The same image is then pushed
there with the same tags.

Docker Hub does not read labels for its page. Paste once:

- **Short description** (100 characters at most): "Overload protection and
  an autoscaling signal for services. One static binary."
- **Overview**: the long description from [README.md](README.md#the-words),
  followed by the two usage snippets above and a link to the repository.
- **Categories**: Monitoring & Observability; Networking.
