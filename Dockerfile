# The server, as Riftdoor Cloud runs it: a static binary on distroless/static, with no libc or OpenSSL packages to patch.
FROM rust:1-alpine@sha256:1906bb6dd3d6de828a5b0707f06fb35c1f1de4e79c3bceb0193df54e7caa6d32 AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
RUN --mount=type=cache,id=riftdoor-cargo,sharing=locked,target=/usr/local/cargo/registry \
    --mount=type=cache,id=riftdoor-target,sharing=locked,target=/src/target \
    cargo build --locked --release && cp target/release/riftdoor / && mkdir /data

FROM gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5
COPY --from=build /riftdoor /riftdoor
COPY --from=build --chown=65532:65532 /data /data
ENV RIFTDOOR_DB=/data/riftdoor.db
VOLUME /data
EXPOSE 8080 7433/udp
ENTRYPOINT ["/riftdoor", "serve"]
