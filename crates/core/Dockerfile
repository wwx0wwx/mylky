FROM rust:1.100 AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY contracts ./contracts
RUN cargo build --release -p oneimg-core

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=build /app/target/release/oneimg-core /usr/local/bin/oneimg-core
COPY --from=build /app/target/release/oneimg-scheduler /usr/local/bin/oneimg-scheduler
ENV ONEIMG_BIND_ADDR=0.0.0.0:18090
EXPOSE 18090
CMD ["oneimg-core"]

