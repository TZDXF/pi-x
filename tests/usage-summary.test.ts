import { test, expect } from "vitest"
import { readFileSync } from "node:fs"
import ts from "typescript"
import { createI18n } from "vue-i18n"

async function loadLocale(locale) {
  const source = readFileSync(new URL(`../src/i18n/locales/${locale}.ts`, import.meta.url), "utf8")
  const output = ts.transpile(source, { module: ts.ModuleKind.ESNext })
  return (await import(`data:text/javascript;base64,${Buffer.from(output).toString("base64")}`)).default
}

test("usage summary is a settings tab reachable from the router and tab registry", () => {
  const router = readFileSync(new URL("../src/lib/router.ts", import.meta.url), "utf8")
  const tabs = readFileSync(new URL("../src/components/settings/tabs.ts", import.meta.url), "utf8")
  expect(router).toMatch(/"archives",\s*"usage",/)
  expect(tabs).toMatch(/id: "usage"/)
  expect(tabs).toMatch(/import\("@\/components\/UsageSummaryPage\.vue"\)/)
  expect(tabs).toMatch(/tabIds: \["model-config", "storage", "archives", "usage", "about"\]/)
})

test("the usage command scans pi session files and serves both transports", () => {
  const usage = readFileSync(new URL("../src-tauri/src/usage.rs", import.meta.url), "utf8")
  const lib = readFileSync(new URL("../src-tauri/src/lib.rs", import.meta.url), "utf8")
  const dispatch = readFileSync(new URL("../src-tauri/src/remote/dispatch/mod.rs", import.meta.url), "utf8")
  // 扫描器复用 sessions::SessionLocations 的默认/自定义目录发现，mtime 缓存不落盘。
  expect(usage).toMatch(/SessionLocations::for_project/)
  expect(usage).toMatch(/SessionLocations::all\(\)/)
  expect(usage).toMatch(/pub async fn usage_summary\(days: Option<u32>, project: Option<String>\)/)
  expect(usage).toMatch(/OnceLock<Mutex<HashMap<PathBuf, SessionUsage>>>/)
  expect(lib).toMatch(/usage::usage_summary/)
  expect(dispatch).toMatch(/usage::handle\(cmd, &a\)/)
})

test("the usage panel keeps token aggregates and filters without cost statistics or session details", () => {
  const page = readFileSync(new URL("../src/components/UsageSummaryPage.vue", import.meta.url), "utf8")
  const api = readFileSync(new URL("../src/api/usage.ts", import.meta.url), "utf8")
  const settings = readFileSync(new URL("../src/components/SettingsPage.vue", import.meta.url), "utf8")
  expect(api).toMatch(/invoke<UsageSummary>\("usage_summary", \{ days, project \}\)/)
  expect(page).not.toMatch(/\bcost\b/i)
  expect(page).not.toMatch(/usage\.metric/)
  expect(settings).not.toMatch(/usage\.totalCost/)
  expect(page).toMatch(/day\.totalTokens/)
  expect(page).toMatch(/t\("usage\.totalTokens"\)/)
  expect(page).not.toMatch(/summary\.sessions\.length/)
  expect(page).not.toMatch(/openSession/)
  expect(page).toMatch(/t\("usage\.byProject"\)/)
  expect(page).toMatch(/t\("usage\.byModel"\)/)
  expect(page).toMatch(/t\("usage\.sourceNote"\)/)
  // 项目过滤复用会话页的搜索交互，选项来自工作区而非筛选后的汇总。
  expect(page).toMatch(/const paths = workspace\.orderedProjects\(\)/)
  expect(page).toMatch(/v-model="projectQuery"/)
  expect(page).toMatch(/@click="selectProject\(path\)"/)
  expect(page).toMatch(/@click="selectProject\('all'\)"/)
  expect(page).not.toMatch(/summary\.value\?\.byProject[\s\S]*?projectOptions/)
  // 百分比柱高需要明确的父级高度，否则柱子会折叠为 0。
  expect(page).toMatch(/class="flex h-full min-w-\[3px\] flex-1 flex-col justify-end"/)
  // 与归档面板同形态，由设置页供给框架；滚动区域仅用于项目下拉。
  expect(page).not.toMatch(/<h1/)
})

test("usage panel copy exists in both locales", async () => {
  for (const locale of ["zh-CN", "en"]) {
    const messages = await loadLocale(locale)
    const i18n = createI18n({ legacy: false, locale, fallbackLocale: false, messages: { [locale]: messages } })
    for (const key of [
      "usage.nav",
      "usage.title",
      "usage.description",
      "usage.range",
      "usage.rangeDays",
      "usage.rangeAll",
      "usage.totalTokens",
      "usage.sessionCount",
      "usage.messageCount",
      "usage.tokenBreakdown",
      "usage.dailyTitle",
      "usage.byProject",
      "usage.byModel",
      "usage.sessionsShort",
      "usage.empty",
      "usage.sourceNote",
    ]) {
      expect(i18n.global.t(key), `${locale}: ${key}`).not.toBe(key)
    }
    expect(messages.usage).not.toHaveProperty("metric")
    expect(messages.usage).not.toHaveProperty("metricCost")
    expect(messages.usage).not.toHaveProperty("metricTokens")
    expect(messages.usage).not.toHaveProperty("totalCost")
    expect(Object.values(messages.usage).join(" ")).not.toMatch(/cost|费用|成本/i)
  }
})
