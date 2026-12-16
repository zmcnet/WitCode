import type { Locale } from "@zcode/shared";
import { DEFAULT_LOCALE, isLocale } from "@zcode/shared";
import zhCN from "./locales/zh-CN.js";
import enUS from "./locales/en-US.js";

type LocaleMessages = Record<string, string>;

/**
 * 日/俄/韩文案表按需加载，避免全部静态进入首屏入口。
 * 日/俄/韩文案表可能缺 key（例如官方版本安全校验文案只有中英），缺失时先合并回退 en-US，
 * 避免界面直接露出 key；中文表是完整的，不需要合并。
 */
const dynamicLocaleLoaders: Partial<Record<Locale, () => Promise<LocaleMessages>>> = {
  "ja-JP": () =>
    import("./locales/ja-JP.js").then((module) => ({ ...enUS, ...module.default })),
  "ru-RU": () =>
    import("./locales/ru-RU.js").then((module) => ({ ...enUS, ...module.default })),
  "ko-KR": () =>
    import("./locales/ko-KR.js").then((module) => ({ ...enUS, ...module.default })),
};

const loadedLocaleMessages = new Map<Locale, LocaleMessages>([
  ["zh-CN", zhCN],
  ["en-US", enUS],
]);
const pendingLocaleLoads = new Map<Locale, Promise<LocaleMessages>>();

/** 同步获取已就绪的语言消息；非中/英语言在动态加载完成前返回 undefined。 */
export function getLocaleMessages(locale: Locale): LocaleMessages | undefined {
  return loadedLocaleMessages.get(locale);
}

/** 语言消息是否已可同步使用（zh-CN / en-US 恒为 true，其他语言在动态加载完成后为 true）。 */
export function isLocaleMessagesLoaded(locale: Locale): boolean {
  return loadedLocaleMessages.has(locale);
}

/** 按需加载语言消息，结果按 locale 缓存并复用同一在途请求。 */
export function loadLocaleMessages(locale: Locale): Promise<LocaleMessages> {
  const loaded = loadedLocaleMessages.get(locale);
  if (loaded) return Promise.resolve(loaded);

  const loader = dynamicLocaleLoaders[locale];
  if (!loader) return Promise.resolve(loadedLocaleMessages.get(DEFAULT_LOCALE)!);

  let pending = pendingLocaleLoads.get(locale);
  if (!pending) {
    pending = loader()
      .then((messages) => {
        loadedLocaleMessages.set(locale, messages);
        return messages;
      })
      .finally(() => {
        pendingLocaleLoads.delete(locale);
      });
    pendingLocaleLoads.set(locale, pending);
  }
  return pending;
}

/**
 * 兼容 ErrorBoundary 的同步查表入口：IntlProvider 使用上面的按需加载 API。
 * 中/英始终可用；日/俄/韩在动态加载完成前回退 en-US，加载完成后返回对应消息。
 */
export const LOCALE_MESSAGES: Record<Locale, LocaleMessages> = new Proxy(
  {
    "zh-CN": zhCN,
    "en-US": enUS,
  } as Partial<Record<Locale, LocaleMessages>>,
  {
    get(target, property) {
      if (typeof property !== "string" || !isLocale(property)) {
        return Reflect.get(target, property);
      }
      return loadedLocaleMessages.get(property) ?? target[property] ?? enUS;
    },
  },
) as Record<Locale, LocaleMessages>;
