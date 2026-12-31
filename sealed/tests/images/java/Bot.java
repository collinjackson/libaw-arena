import com.google.gson.*;
import java.net.URI;
import java.net.http.*;
import java.util.*;

public class Bot {
    static final String URL = System.getenv("BATTLE_LAB_BOT_URL"), KEY = System.getenv("BATTLE_LAB_BOT_KEY");
    static final HttpClient http = HttpClient.newHttpClient();
    static int x = (int) 2463534242L;

    static int number(int n) {
        x ^= x << 13;
        x ^= x >>> 17;
        x ^= x << 5;
        return Integer.remainderUnsigned(x, n);
    }

    static JsonObject call(String method, String path, JsonObject body) throws Exception {
        var q = HttpRequest.newBuilder(URI.create(URL + path)).header("Authorization", "Bearer " + KEY).header("Content-Type", "application/json")
            .method(method, body == null ? HttpRequest.BodyPublishers.noBody() : HttpRequest.BodyPublishers.ofString(body.toString())).build();
        var r = http.send(q, HttpResponse.BodyHandlers.ofString());
        if (r.statusCode() != 200) throw new RuntimeException(path + ": " + r.statusCode() + " " + r.body());
        return JsonParser.parseString(r.body()).getAsJsonObject();
    }

    static JsonObject of(Object... kv) {
        var o = new JsonObject();
        for (int i = 0; i < kv.length; i += 2) o.add((String) kv[i], kv[i + 1] instanceof JsonElement e ? e : new Gson().toJsonTree(kv[i + 1]));
        return o;
    }

    static JsonArray options(String game, JsonObject o, String query, JsonObject args) throws Exception {
        args.addProperty("cursor", 0);
        return call("POST", game + "/options", of("expectedVersion", o.get("version"), "query", query, "args", args)).getAsJsonArray("options");
    }

    static String text(JsonObject o, String k) { return o.get(k).isJsonNull() ? null : o.get(k).getAsString(); }

    static void turn(String game) throws Exception {
        var o = call("GET", game + "/observation", null);
        var me = text(o, "playerId");
        var lease = call("POST", game + "/lease", of("workerId", "w"));
        var asked = new HashSet<String>();
        while (me.equals(text(o.getAsJsonObject("battlefield"), "currentPlayerId"))) {
            JsonObject pick = null;
            for (var e : o.getAsJsonObject("battlefield").getAsJsonArray("units")) {
                var u = e.getAsJsonObject();
                if (!me.equals(text(u, "ownerId")) || u.get("hasActed").getAsBoolean() || !asked.add(text(u, "id"))) continue;
                var l = options(game, o, "UNIT", of("unitId", text(u, "id")));
                if (l.size() > 0) { pick = l.get(number(l.size())).getAsJsonObject(); break; }
            }
            if (pick == null && number(4) != 0) {
                var l = options(game, o, "PRODUCTION", of());
                if (l.size() > 0) pick = l.get(number(l.size())).getAsJsonObject();
            }
            var a = of("submissionId", UUID.randomUUID().toString(), "expectedVersion", o.get("version"), "workerId", "w", "generation", lease.get("generation"));
            if (pick != null) a.add("optionId", pick.get("optionId")); else a.addProperty("operation", "END_TURN");
            o = call("POST", game + "/actions", a).getAsJsonObject("observation");
            if (pick == null) return;
        }
    }

    public static void main(String[] a) throws Exception {
        for (;;) {
            for (var e : call("GET", "/games", null).getAsJsonArray("games")) {
                var g = e.getAsJsonObject();
                if ("PLAYING".equals(text(g, "phase")) && text(g, "playerId").equals(text(g, "currentPlayerId"))) turn("/games/" + text(g, "gameId"));
            }
            Thread.sleep(20);
        }
    }
}
