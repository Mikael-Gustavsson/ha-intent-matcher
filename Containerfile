# CPU-only image. Models are downloaded on first start into /data (mount a volume to keep them).
#   podman build -t ha-intent-matcher .
#   podman run -v ./examples/sentences/sv:/sentences:ro -v hims-data:/data -p 8090:8090 ha-intent-matcher \
#     --sentences /sentences
FROM docker.io/library/python:3.13-slim
WORKDIR /app
COPY requirements.txt .
RUN pip install --no-cache-dir --index-url https://download.pytorch.org/whl/cpu torch \
 && pip install --no-cache-dir -r requirements.txt
COPY ha_intent_matcher ha_intent_matcher
ENV HF_HOME=/data/hf PYTHONUNBUFFERED=1
EXPOSE 8090
# Listens on all interfaces inside the container; pass --host 127.0.0.1 last to override with host networking.
ENTRYPOINT ["python", "-m", "ha_intent_matcher", "--host", "0.0.0.0", "--cache-dir", "/data/cache"]
