# A Node service that starts under loadline.
#
# loadline is one static binary with no dependencies, so it is copied out of
# its own image into yours. Nothing else about your image changes.
#
#   docker build -f deploy/docker/Dockerfile -t orders .

FROM node:24-slim

WORKDIR /app
COPY package.json package-lock.json ./
# @loadline/node in your dependencies is what lets loadline see inside the
# process (event loop, heap) and limit queue consumers. Without it, loadline
# still protects the HTTP side from outside.
RUN npm ci --omit=dev
COPY . .

COPY --from=ghcr.io/your_github_org/loadline:0.1 /loadline /usr/local/bin/loadline

USER node
EXPOSE 8080
# loadline listens on 8080, starts the workers (each is told its own port in
# $PORT) and passes requests on to them.
ENV LOADLINE_LISTEN=8080 \
    LOADLINE_PROFILE=latency \
    LOADLINE_LOG_FORMAT=json
ENTRYPOINT ["loadline", "run", "--"]
CMD ["node", "server.js"]
