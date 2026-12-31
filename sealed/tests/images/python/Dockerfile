FROM python:3.13-slim
RUN pip install --no-cache-dir numpy==2.4.0
COPY bot.py /app/
WORKDIR /app
CMD ["python", "bot.py"]
