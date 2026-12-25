FROM rust:slim-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY . .
RUN cargo build --release -p phase-site

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
  && rm -rf /var/lib/apt/lists/* \
  && useradd --system --home-dir /var/lib/phase-site --shell /usr/sbin/nologin site \
  && mkdir -p /var/lib/phase-site /app/docs && chown site:site /var/lib/phase-site
WORKDIR /app
COPY --from=build /app/target/release/phase-site /usr/local/bin/phase-site
COPY docs/ONBOARDING.md /app/docs/ONBOARDING.md
USER site
ENV SITE_BIND=0.0.0.0:8787 \
    SITE_DB=/var/lib/phase-site/site.db \
    SITE_ONBOARDING_DOC=/app/docs/ONBOARDING.md
EXPOSE 8787
HEALTHCHECK --interval=30s --timeout=5s CMD curl -fsS http://127.0.0.1:8787/health || exit 1
ENTRYPOINT ["phase-site"]
