package loadline.fixtures;

import jakarta.servlet.http.HttpServletRequest;
import org.springframework.boot.SpringApplication;
import org.springframework.boot.autoconfigure.SpringBootApplication;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.web.bind.annotation.RequestParam;
import org.springframework.web.bind.annotation.RestController;

/**
 * A small Spring Boot service for the tests. It knows nothing about
 * loadline: having the SDK on the class path is all there is to it.
 */
@SpringBootApplication
@RestController
public class App {
  public static void main(String[] args) {
    SpringApplication.run(App.class, args);
  }

  private static String answer(HttpServletRequest request) {
    return "{\"pid\":" + ProcessHandle.current().pid() + ",\"worker\":\"" + System.getenv("LOADLINE_WORKER") + "\",\"url\":\""
        + request.getRequestURI() + "\"}";
  }

  /** Answers after {@code ms}. */
  @GetMapping(path = "/work", produces = "application/json")
  String work(@RequestParam(name = "ms", defaultValue = "0") long ms, HttpServletRequest request) throws InterruptedException {
    Thread.sleep(ms);
    return answer(request);
  }

  @GetMapping(path = "/item/{id}", produces = "application/json")
  String item(@PathVariable("id") String id, HttpServletRequest request) throws InterruptedException {
    Thread.sleep(Long.parseLong(System.getProperty("delay.ms", "20")));
    return answer(request);
  }
}
