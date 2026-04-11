FROM ghcr.io/astral-sh/uv:latest AS uv

FROM python:3.10-slim

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update && apt-get install -y \
    libreoffice-writer \
    libreoffice-java-common \
    curl \
    git \
    libmagic1 \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY --from=uv /uv /uvx /usr/local/bin/

ENV VIRTUAL_ENV=/app/.venv
ENV PATH="/app/.venv/bin:/usr/local/bin:$PATH"

COPY requirements.txt .
RUN /usr/local/bin/uv venv && /usr/local/bin/uv pip install --no-cache -r requirements.txt

RUN playwright install --with-deps chromium

COPY protos/ ./protos/
RUN python -m grpc_tools.protoc -I. --python_out=. --grpc_python_out=. ./protos/ingestion.proto \
    && python -m grpc_tools.protoc -I. --python_out=. --grpc_python_out=. ./protos/inference.proto \
    && sed -i 's/^import ingestion_pb2/from protos import ingestion_pb2/' ./protos/ingestion_pb2_grpc.py \
    && sed -i 's/^import inference_pb2/from protos import inference_pb2/' ./protos/inference_pb2_grpc.py

COPY . .

RUN mkdir -p /app/data/uploads /app/data/results

ENV PYTHONUNBUFFERED=1

CMD ["python3", "app.py"]
