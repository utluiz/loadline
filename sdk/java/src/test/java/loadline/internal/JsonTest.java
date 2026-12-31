package loadline.internal;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;

import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import org.junit.jupiter.api.Test;

class JsonTest {
  @Test
  void writesWhatTheProtocolNeeds() {
    Map<String, Object> message = new LinkedHashMap<>();
    message.put("t", "report");
    message.put("done", 41L);
    message.put("inflight", 12);
    message.put("avg", 13.2);
    message.put("whole", 3.0);
    message.put("lat", new double[] {18.2, 22.9, 17});
    message.put("names", List.of("a", "b"));
    message.put("ok", true);
    message.put("none", null);
    message.put("nan", Double.NaN);
    message.put("nested", Map.of("limit", 536870912L));
    assertEquals(
        "{\"t\":\"report\",\"done\":41,\"inflight\":12,\"avg\":13.2,\"whole\":3,\"lat\":[18.2,22.9,17],"
            + "\"names\":[\"a\",\"b\"],\"ok\":true,\"none\":null,\"nan\":null,\"nested\":{\"limit\":536870912}}",
        Json.write(message));
  }

  @Test
  void aMessageStaysOnOneLineWhateverIsInIt() {
    String written = Json.write(Map.of("name", "a\"b\\c\nd\re\tf\u0001g\u2028h"));
    assertEquals("{\"name\":\"a\\\"b\\\\c\\nd\\re\\tf\\u0001g\\u2028h\"}", written);
    assertEquals(-1, written.indexOf('\n'));
    assertEquals(Map.of("name", "a\"b\\c\nd\re\tf\u0001g\u2028h"), Json.read(written));
  }

  @Test
  void readsWhatTheAgentSends() {
    Map<String, Object> welcome =
        Json.object(" {\"t\":\"welcome\",\"v\":1,\"report_ms\":250,\"proxied\":[\"http\"],\"observe_only\":false,\"profile\":\"latency\"} ");
    assertEquals("welcome", welcome.get("t"));
    assertEquals(1.0, welcome.get("v"));
    assertEquals(250.0, welcome.get("report_ms"));
    assertEquals(List.of("http"), welcome.get("proxied"));
    assertEquals(false, welcome.get("observe_only"));

    Map<String, Object> limits = Json.object("{\"t\":\"limits\",\"pools\":{\"http\":{\"limit\":null,\"enforced_by\":\"proxy\"},\"jobs\":{\"limit\":12}}}");
    Map<?, ?> pools = (Map<?, ?>) limits.get("pools");
    assertEquals(Arrays.asList("http", "jobs"), List.copyOf(pools.keySet()));
    assertNull(((Map<?, ?>) pools.get("http")).get("limit"));
    assertEquals(12.0, ((Map<?, ?>) pools.get("jobs")).get("limit"));

    assertEquals(List.of(-1.5e3, 0.0, "\u00e9\uD83D\uDE00/"), Json.read("[-1.5e3, 0, \"\\u00e9\\ud83d\\ude00\\/\"]"));
    assertEquals(Map.of(), Json.read("{}"));
    assertEquals(List.of(), Json.read("[ ]"));
  }

  @Test
  void whatIsNotJsonIsNotAMessage() {
    for (String text :
        new String[] {
          "", "not json", "{", "{\"t\":}", "{\"t\":\"x\",}", "{\"t\" \"x\"}", "[1,2", "\"open", "{\"a\":1} trailing", "{'a':1}",
          "{\"a\":\"\\x\"}", "{\"a\":\"\\u12\"}", "[1 2]", "nul", "-", "[" .repeat(100) + "]".repeat(100)
        }) {
      assertThrows(IllegalArgumentException.class, () -> Json.read(text), text);
      assertNull(Json.object(text), text);
    }
    // Valid JSON that is not an object is not a message either.
    assertNull(Json.object("[1,2,3]"));
    assertNull(Json.object("7"));
    assertNull(Json.object("null"));
  }
}
