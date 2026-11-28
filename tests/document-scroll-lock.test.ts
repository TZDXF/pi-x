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
/** 去掉注释再解析:注释里也有逗号与括号,否则选择器切分会把注文当成选择器 */
const baseCss = read("src/styles/base.css").replace(/\/\*[\s\S]*?\*\//g, "")

test("pins the document layer to the viewport and disables overflow + rubber-band", () => {
  const blocks = [...baseCss.matchAll(/(?<selector>[^{}]+)\{(?<body>[^{}]*)\}/g)]
    .filter(({ groups }) =>
      groups!
        .selector!.split(",")
        .map(part => part.trim())
        .includes("html"),
    )
    .map(({ groups }) => groups!.body!)
  const locked = blocks.some(
    body =>
      /height:\s*100%/u.test(body) && /overflow:\s*hidden/u.test(body) && /overscroll-behavior:\s*none/u.test(body),
  )
  expect(locked, "html 必须同时有 height:100% / overflow:hidden / overscroll-behavior:none").toBe(true)

  const appBlocks = [...baseCss.matchAll(/(?<selector>[^{}]+)\{(?<body>[^{}]*)\}/g)]
    .filter(({ groups }) =>
      groups!
        .selector!.split(",")
        .map(part => part.trim())
        .includes("#app"),
    )
    .map(({ groups }) => groups!.body!)
  expect(appBlocks.some(body => /height:\s*100%/u.test(body))).toBe(true)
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
