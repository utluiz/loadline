# syntax=docker/dockerfile:1

# The loadline image is the static binary and nothing else: no shell, no
# package manager, no libc. It is built from binaries that the release
# workflow has already compiled (scripts/dist.sh), one per architecture.
#
# Two ways to use it:
#
#   As a source for your own image, so that loadline starts your service
#   and sees the same CPU and memory limits it does:
#
#     COPY --from=ghcr.io/your_github_org/loadline:0.1 /loadline /usr/local/bin/loadline
#     ENTRYPOINT ["loadline", "run", "--listen", "8080", "--"]
#     CMD ["node", "server.js"]
#
#   As a sidecar container next to your service (see deploy/kubernetes).

FROM scratch

ARG TARGETARCH

COPY --chmod=0755 dist/docker/${TARGETARCH}/loadline /loadline
COPY LICENSE NOTICE THIRD_PARTY_NOTICES.md /licenses/

# Somewhere to write for a process that is not root: the SDK socket and the
# learned limits. As a sidecar, mount the volume you share with the service
# over /run/loadline.
COPY --chown=65532:65532 packaging/docker/rootfs/run /run
COPY --chmod=1777 packaging/docker/rootfs/tmp /tmp

ENV LOADLINE_SOCKET=/run/loadline/loadline.sock \
    LOADLINE_STATE_FILE=/run/loadline/state.json

LABEL org.opencontainers.image.title="loadline" \
      org.opencontainers.image.description="Overload protection and an autoscaling signal for services: finds the load a node can carry, holds it there, and reports how full it is." \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.source="https://github.com/your_github_org/loadline" \
      org.opencontainers.image.documentation="https://github.com/your_github_org/loadline#readme"

USER 65532:65532
ENTRYPOINT ["/loadline"]
CMD ["agent"]
