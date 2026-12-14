FROM rust:1-slim AS builder
WORKDIR /build
COPY Cargo.toml Cargo.lock build.rs ./
COPY src ./src
COPY templates ./templates
COPY static ./static
RUN mkdir /data && cargo build --release --locked

FROM gcr.io/distroless/cc-debian13:nonroot
WORKDIR /app
COPY --from=builder --chown=65532:65532 /data /app/data
COPY --from=builder /build/target/release/sun /usr/local/bin/sun
COPY config.example.toml /app/config.toml
ENV SUN_CONFIG=/app/config.toml SUN_BIND=0.0.0.0:3030
EXPOSE 3030
ENTRYPOINT ["/usr/local/bin/sun"]
