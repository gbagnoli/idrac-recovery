FROM rust:alpine AS build
RUN apk add --no-cache build-base
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
COPY templates templates
ARG SOURCE_REVISION=unknown
RUN IDRAC_SOURCE_REVISION="$SOURCE_REVISION" cargo build --locked --release

FROM scratch
ARG SOURCE_REVISION=unknown
LABEL org.opencontainers.image.revision="$SOURCE_REVISION"
COPY --from=build /src/target/release/idrac-recovery /idrac-recovery
USER 65532:65532
ENV RECOVERY_LISTEN=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["/idrac-recovery"]
