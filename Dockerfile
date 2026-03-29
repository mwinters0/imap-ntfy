FROM docker.io/library/rust:1-alpine AS builder

RUN apk add --no-cache \
    openssl \
    openssl-libs-static \
    openssl-dev

WORKDIR /src
COPY . .

RUN cargo build --release
RUN cp /src/target/release/imap-ntfy /usr/local/bin/

RUN apk del openssl-dev && \
    rm -rf /src && \
    rm -rf /usr/local/cargo && \
    rm -rf /usr/local/rustup

#---

FROM scratch AS release
COPY --from=builder / /

RUN mkdir /data
WORKDIR /data

CMD ["imap-ntfy"]
