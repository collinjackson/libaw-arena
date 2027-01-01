# PyTorch for CPUs. `pip install torch` alone brings CUDA's libraries, several GB, and the image would be too large.
FROM python:3.13-slim
WORKDIR /app
RUN pip install --no-cache-dir numpy && pip install --no-cache-dir torch --index-url https://download.pytorch.org/whl/cpu
COPY *.py *.pt* ./
# Random weights if the folder has none.
RUN python net.py weights.pt
CMD ["python", "bot.py"]
