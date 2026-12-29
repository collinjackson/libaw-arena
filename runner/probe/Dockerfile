# The probe: what the container around bot-runner could reach if code escaped it entirely (runner/deploy.sh probe).
ARG RUNNER
FROM ${RUNNER} AS runner
FROM python:3.13-slim-bookworm
COPY --from=runner /bot-runner /bot-runner
COPY --from=runner /empty /empty
COPY probe.py /probe.py
CMD ["python3", "-I", "/probe.py"]
