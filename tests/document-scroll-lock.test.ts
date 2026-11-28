import { readFileSync } from "node:fs"
import { test, expect } from "vitest"

// 回归守卫(TZD-166):文档层滚动锁只能留在文档层。
// node 环境无法真的滚动,这里锁住三件容易被后续改动悄悄破坏的事:
// 1) html/body 钉住视口高度并关掉溢出与弹性(rubber-band),否则触屏注入的带 phase
//    连续滚动会重新落到文档层,把整窗内容当刚体平移;
// 2) #app 仍按视口定尺寸,不跟着内容长高;
// 3) 文档层被锁住的窗口里,原先靠文档滚动的两个入口各自下沉为滚动容器
//    (远程登录页与流式诊断页),否则小窗口下会被静默裁掉。
const read = (path: string) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8")
/** 去掉注释再解析:注释里也有逗号与分号,否则选择器切分与声明切分会把注文当成 CSS */
const baseCss = read("src/styles/base.css").replace(/\/\*[\s\S]*?\*\//g, "")

/**
 * 按 CSS 层叠取某选择器上「最后一条生效」的声明值(取不到返回 null)。
 *
 * 两道坑都要避开,否则守卫会退化成永远绿:
 * - 未锚定的 `/height:\s*100%/` 会被 `min-height: 100%` 命中。`#app` 写 min-height
 *   时它会跟着内容长高,再被文档层的 overflow:hidden 静默裁掉(看不到也够不着),
 *   而这正是守卫声称要拦的退化。=> 按 `;` 切声明、属性名精确比对。
 * - 同一选择器可以出现多次,浏览器取后写覆盖前写。若只判「有一块合规就过」,
 *   在锁之后追加 `#app { height: auto }` / `html, body { overflow: visible }`
 *   仍会绿,而实际生效的恰恰是后一条。=> 按块序扫描、后写覆盖前写。
 *
 * 只按出现顺序取最后一条(本守卫关心的同选择器场景特异性相同);不模拟跨特异性
 * 层叠与 @layer 优先级,那需要完整的 cascade 实现,超出这条守卫的意图。
 */
function lastDeclaration(css: string, selector: string, property: string): string | null {
  let value: string | null = null
  for (const { groups } of css.matchAll(/(?<selector>[^{}]+)\{(?<body>[^{}]*)\}/g)) {
    const selectors = groups!.selector!.split(",").map(part => part.trim())
    if (!selectors.includes(selector)) {
      continue
    }
    for (const declaration of groups!.body!.split(";")) {
      const trimmed = declaration.trim()
      const colon = trimmed.indexOf(":")
      if (colon <= 0) {
        continue
      }
      if (trimmed.slice(0, colon).trim() !== property) {
        continue
      }
      value = trimmed
        .slice(colon + 1)
        .replace(/\s+/gu, "")
        .replace(/!important$/u, "")
    }
  }
  return value
}

test("pins the document layer to the viewport and disables overflow + rubber-band", () => {
  // html 与 body 逐个别断言：这条锁两半都要挡住。之前只断言 html，追加
  // `body { overflow: auto }` / `body { height: auto }` 时守卫仍然全绿（该红未红），
  // 而 body 失守的后果恰好就是本次要挡的整窗位移。与 RepoMeow 侧同构。
  for (const selector of ["html", "body"]) {
    expect(lastDeclaration(baseCss, selector, "height"), `${selector} 最终生效的 height`).toBe("100%")
    expect(lastDeclaration(baseCss, selector, "overflow"), `${selector} 最终生效的 overflow`).toBe("hidden")
    expect(
      lastDeclaration(baseCss, selector, "overscroll-behavior"),
      `${selector} 最终生效的 overscroll-behavior`,
    ).toBe("none")
  }
})

test("sizes #app from the viewport instead of content", () => {
  // 独立用例：与 RepoMeow 同构，失败时能直接归因到 #app（并回文档层用例会误归因）。
  expect(lastDeclaration(baseCss, "#app", "height"), "#app 最终生效的 height").toBe("100%")
})

test("windows that used to scroll the document get their own scroll container", () => {
  // 远程登录页:main 自己滚,卡片改用 m-auto 居中(overflow 容器里 flex 居中会裁掉顶部)。
  const remoteEntry = read("src/components/RemoteEntry.vue")
  expect(remoteEntry).toMatch(/class="flex h-\[100dvh\] items-center justify-center overflow-y-auto overscroll-contain/)
  expect(remoteEntry).toMatch(/<div class="m-auto w-full max-w-sm/)

  // 流式诊断页:自己当滚动容器,不再让文档层承接。
  const demo = read("src/demo/StreamingDemo.vue")
  expect(demo).toMatch(/height: 100dvh;/)
  expect(demo).toMatch(/overflow-y: auto;/)
})

test("the app shell keeps inner scrolling on its own containers", () => {
  expect(read("src/App.vue")).toMatch(/class="desktop-shell flex h-\[100dvh\] overflow-hidden/)
  expect(read("src/components/ConversationTimeline.vue")).toMatch(/overflow-y-auto|overscroll-behavior: contain/)
})
