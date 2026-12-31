FROM eclipse-temurin:25-jdk AS build
ADD https://repo1.maven.org/maven2/com/google/code/gson/gson/2.13.2/gson-2.13.2.jar /app/gson.jar
COPY Bot.java /app/
RUN cd /app && javac -cp gson.jar Bot.java
FROM eclipse-temurin:25-jre
COPY --from=build /app /app
WORKDIR /app
CMD ["java", "-cp", "gson.jar:.", "Bot"]
