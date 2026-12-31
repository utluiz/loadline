package loadline.internal;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * Just enough JSON for the protocol, so that the SDK needs no library:
 * objects, arrays, strings, numbers, booleans and null.
 *
 * <p>Reading gives {@code Map<String, Object>}, {@code List<Object>}, {@code
 * String}, {@code Double}, {@code Boolean} and {@code null}. Not part of the
 * SDK's API.
 */
public final class Json {
  private Json() {}

  /** Nesting deeper than this is not something the agent sends. */
  private static final int MAX_DEPTH = 32;

  // -- writing ------------------------------------------------------------------

  public static String write(Object value) {
    StringBuilder out = new StringBuilder(256);
    write(out, value);
    return out.toString();
  }

  private static void write(StringBuilder out, Object value) {
    if (value == null) {
      out.append("null");
    } else if (value instanceof String) {
      string(out, (String) value);
    } else if (value instanceof Boolean) {
      out.append(((Boolean) value).booleanValue());
    } else if (value instanceof Double || value instanceof Float) {
      number(out, ((Number) value).doubleValue());
    } else if (value instanceof Number) {
      out.append(((Number) value).longValue());
    } else if (value instanceof Map) {
      out.append('{');
      boolean first = true;
      for (Map.Entry<?, ?> entry : ((Map<?, ?>) value).entrySet()) {
        if (!first) out.append(',');
        first = false;
        string(out, String.valueOf(entry.getKey()));
        out.append(':');
        write(out, entry.getValue());
      }
      out.append('}');
    } else if (value instanceof double[]) {
      out.append('[');
      double[] numbers = (double[]) value;
      for (int i = 0; i < numbers.length; i++) {
        if (i > 0) out.append(',');
        number(out, numbers[i]);
      }
      out.append(']');
    } else if (value instanceof Iterable) {
      out.append('[');
      boolean first = true;
      for (Object item : (Iterable<?>) value) {
        if (!first) out.append(',');
        first = false;
        write(out, item);
      }
      out.append(']');
    } else {
      string(out, value.toString());
    }
  }

  private static void number(StringBuilder out, double number) {
    if (Double.isNaN(number) || Double.isInfinite(number)) {
      // JSON has no way to say it.
      out.append("null");
    } else if (number == Math.rint(number) && Math.abs(number) < 1e15) {
      out.append((long) number);
    } else {
      out.append(number);
    }
  }

  private static void string(StringBuilder out, String text) {
    out.append('"');
    for (int i = 0; i < text.length(); i++) {
      char c = text.charAt(i);
      switch (c) {
        case '"':
          out.append("\\\"");
          break;
        case '\\':
          out.append("\\\\");
          break;
        case '\n':
          out.append("\\n");
          break;
        case '\r':
          out.append("\\r");
          break;
        case '\t':
          out.append("\\t");
          break;
        default:
          // Control characters, and the two line separators that would end
          // the line a message has to fit on.
          if (c < 0x20 || c == 0x2028 || c == 0x2029) {
            out.append(String.format("\\u%04x", (int) c));
          } else {
            out.append(c);
          }
      }
    }
    out.append('"');
  }

  // -- reading ------------------------------------------------------------------

  /**
   * Parses one JSON value.
   *
   * @throws IllegalArgumentException if {@code text} is not JSON
   */
  public static Object read(String text) {
    Reader reader = new Reader(text);
    reader.blank();
    Object value = reader.value(0);
    reader.blank();
    if (reader.at < text.length()) throw reader.error("something follows the value");
    return value;
  }

  /** The object in {@code text}, or {@code null} if it is anything else, malformed input included. */
  @SuppressWarnings("unchecked")
  public static Map<String, Object> object(String text) {
    try {
      Object value = read(text);
      return value instanceof Map ? (Map<String, Object>) value : null;
    } catch (RuntimeException notJson) {
      return null;
    }
  }

  private static final class Reader {
    private final String text;
    private int at;

    Reader(String text) {
      this.text = text;
    }

    IllegalArgumentException error(String what) {
      return new IllegalArgumentException("not JSON at " + at + ": " + what);
    }

    void blank() {
      while (at < text.length()) {
        char c = text.charAt(at);
        if (c != ' ' && c != '\t' && c != '\n' && c != '\r') return;
        at++;
      }
    }

    char next() {
      if (at >= text.length()) throw error("ends early");
      return text.charAt(at);
    }

    void expect(String word) {
      if (!text.startsWith(word, at)) throw error("expected " + word);
      at += word.length();
    }

    Object value(int depth) {
      if (depth > MAX_DEPTH) throw error("nested too deeply");
      char c = next();
      switch (c) {
        case '{':
          return object(depth);
        case '[':
          return array(depth);
        case '"':
          return string();
        case 't':
          expect("true");
          return Boolean.TRUE;
        case 'f':
          expect("false");
          return Boolean.FALSE;
        case 'n':
          expect("null");
          return null;
        default:
          return number();
      }
    }

    Map<String, Object> object(int depth) {
      Map<String, Object> object = new LinkedHashMap<>();
      at++;
      blank();
      if (next() == '}') {
        at++;
        return object;
      }
      for (;;) {
        blank();
        if (next() != '"') throw error("expected a key");
        String key = string();
        blank();
        if (next() != ':') throw error("expected :");
        at++;
        blank();
        object.put(key, value(depth + 1));
        blank();
        char c = next();
        at++;
        if (c == '}') return object;
        if (c != ',') throw error("expected , or }");
      }
    }

    List<Object> array(int depth) {
      List<Object> array = new ArrayList<>();
      at++;
      blank();
      if (next() == ']') {
        at++;
        return array;
      }
      for (;;) {
        blank();
        array.add(value(depth + 1));
        blank();
        char c = next();
        at++;
        if (c == ']') return array;
        if (c != ',') throw error("expected , or ]");
      }
    }

    String string() {
      at++;
      StringBuilder out = new StringBuilder();
      for (;;) {
        char c = next();
        at++;
        if (c == '"') return out.toString();
        if (c != '\\') {
          out.append(c);
          continue;
        }
        char escaped = next();
        at++;
        switch (escaped) {
          case '"':
          case '\\':
          case '/':
            out.append(escaped);
            break;
          case 'b':
            out.append('\b');
            break;
          case 'f':
            out.append('\f');
            break;
          case 'n':
            out.append('\n');
            break;
          case 'r':
            out.append('\r');
            break;
          case 't':
            out.append('\t');
            break;
          case 'u':
            if (at + 4 > text.length()) throw error("ends early");
            try {
              out.append((char) Integer.parseInt(text.substring(at, at + 4), 16));
            } catch (NumberFormatException e) {
              throw error("bad \\u escape");
            }
            at += 4;
            break;
          default:
            throw error("bad escape");
        }
      }
    }

    Double number() {
      int start = at;
      while (at < text.length() && "+-0123456789.eE".indexOf(text.charAt(at)) >= 0) at++;
      if (at == start) throw error("unexpected character");
      try {
        return Double.valueOf(text.substring(start, at));
      } catch (NumberFormatException e) {
        throw error("bad number");
      }
    }
  }
}
