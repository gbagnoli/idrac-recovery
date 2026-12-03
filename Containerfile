FROM rust:alpine AS build
RUN apk add --no-cache build-base
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
COPY templates templates
RUN cargo build --locked --release

FROM scratch
COPY --from=build /src/target/release/idrac-recovery /idrac-recovery
USER 65532:65532
ENV RECOVERY_LISTEN=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["/idrac-recovery"]
