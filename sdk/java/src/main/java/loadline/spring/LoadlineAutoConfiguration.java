package loadline.spring;

import java.nio.file.Path;
import loadline.Loadline;
import loadline.LoadlineOptions;
import loadline.Profile;
import loadline.servlet.HttpOptions;
import loadline.servlet.LoadlineFilter;
import org.springframework.boot.autoconfigure.AutoConfiguration;
import org.springframework.boot.autoconfigure.condition.ConditionalOnClass;
import org.springframework.boot.autoconfigure.condition.ConditionalOnMissingBean;
import org.springframework.boot.autoconfigure.condition.ConditionalOnWebApplication;
import org.springframework.boot.context.properties.EnableConfigurationProperties;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Condition;
import org.springframework.context.annotation.ConditionContext;
import org.springframework.context.annotation.Conditional;
import org.springframework.context.annotation.Configuration;
import org.springframework.core.Ordered;
import org.springframework.core.env.Environment;
import org.springframework.core.type.AnnotatedTypeMetadata;

/**
 * Puts loadline into a Spring Boot application that has this library on its
 * class path, with no code changes: the application connects to the agent,
 * reports the JVM's readings, and its HTTP requests are limited by a {@link
 * LoadlineFilter} at the front of the filter chain.
 *
 * <p>{@code loadline.enabled=false} (or {@code LOADLINE_DISABLED=1}) turns
 * all of it off, {@code loadline.http.enabled=false} (or {@code
 * LOADLINE_HTTP=off}) the filter alone. A {@link Loadline} or {@link
 * LoadlineFilter} bean of the application's own replaces the one made here.
 */
@AutoConfiguration
@Conditional(LoadlineAutoConfiguration.Enabled.class)
@EnableConfigurationProperties(LoadlineProperties.class)
public class LoadlineAutoConfiguration {

  /** The instance of the process, {@link Loadline#get()}, started with the application's properties. */
  @Bean(destroyMethod = "stop")
  @ConditionalOnMissingBean
  public Loadline loadline(LoadlineProperties properties, Environment environment) {
    LoadlineOptions options =
        new LoadlineOptions()
            .spawn(properties.isSpawn())
            .runtime(properties.isRuntime())
            .debug(properties.isDebug());
    if (properties.getSocket() != null && !properties.getSocket().isBlank()) {
      options.socket(Path.of(properties.getSocket()));
    }
    Profile profile = Profile.parse(properties.getProfile());
    if (profile != null) options.profile(profile);
    String name = properties.getName() != null ? properties.getName() : environment.getProperty("spring.application.name");
    if (name != null && !name.isBlank()) options.name(name);
    if (properties.getHold() != null) options.hold(properties.getHold());
    if (properties.getMaxThreads() != null && properties.getMaxThreads() > 0) {
      options.maxThreads(properties.getMaxThreads());
    }
    return Loadline.get().start(options);
  }

  /** The servlet filter, for applications that serve HTTP from a servlet container. */
  @Configuration(proxyBeanMethods = false)
  @ConditionalOnClass(name = "jakarta.servlet.Filter")
  @ConditionalOnWebApplication(type = ConditionalOnWebApplication.Type.SERVLET)
  @Conditional(HttpEnabled.class)
  static class Http {
    @Bean
    @ConditionalOnMissingBean(LoadlineFilter.class)
    LoadlineFilter loadlineFilter(Loadline loadline, LoadlineProperties properties) {
      LoadlineProperties.Http http = properties.getHttp();
      HttpOptions options =
          new HttpOptions()
              .pool(http.getPool())
              .profile(Profile.parse(http.getProfile()))
              .max(http.getMax())
              .min(http.getMin())
              .queueTimeout(http.getQueueTimeout())
              .shedStatus(http.getShedStatus())
              .healthPaths(http.getHealthPaths());
      return new OrderedFilter(loadline, options, http.getOrder());
    }
  }

  /** Spring Boot registers a filter bean for every request, in the order the bean gives. */
  static final class OrderedFilter extends LoadlineFilter implements Ordered {
    private final int order;

    OrderedFilter(Loadline loadline, HttpOptions options, int order) {
      super(loadline, options);
      this.order = order;
    }

    @Override
    public int getOrder() {
      return order;
    }
  }

  private static boolean off(String value) {
    return value != null && value.trim().matches("(?i)0|false|no|off");
  }

  private static boolean yes(String value) {
    return value != null && value.trim().matches("(?i)1|true|yes");
  }

  /** Not {@code loadline.enabled=false}, and not the SDK's own {@code LOADLINE_DISABLED=1}. */
  static final class Enabled implements Condition {
    @Override
    public boolean matches(ConditionContext context, AnnotatedTypeMetadata metadata) {
      Environment environment = context.getEnvironment();
      return !off(environment.getProperty("loadline.enabled")) && !yes(environment.getProperty("LOADLINE_DISABLED"));
    }
  }

  /** Not {@code loadline.http.enabled=false}, and not {@code LOADLINE_HTTP=off} as the Node SDK reads it. */
  static final class HttpEnabled implements Condition {
    @Override
    public boolean matches(ConditionContext context, AnnotatedTypeMetadata metadata) {
      Environment environment = context.getEnvironment();
      return !off(environment.getProperty("loadline.http.enabled")) && !off(environment.getProperty("LOADLINE_HTTP"));
    }
  }
}
