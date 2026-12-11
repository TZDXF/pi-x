import { readdirSync, readFileSync } from "node:fs"
import { test, expect } from "vitest"

// vitest.config.ts 里 isolate: false：同一 worker 内所有测试文件共享模块图，某个文件 vi.mock 的
// 结果会被缓存成该模块的唯一实例，之后导入它的用例（含经源码间接导入的用例）拿到的是同一个对象。
// 所以对「跨文件共享」的模块做只给部分导出的 mock，会让后续用例报
// `No "xxx" export is defined on the "yyy" mock` 而随机失败（TZD-243：
// `@/lib/ssh` 少了 isRemoteUri）。这类模块的 mock 必须展开真实导出，
// 形如 `vi.mock(import("@/lib/ssh"), async importOriginal => ({ ...(await importOriginal()), ... }))`。
// 新发现的共享模块加进这个清单即可；用例私有、没有别的用例间接导入的模块不受此约束。
const SHARED_MODULES = ["@/lib/ssh"]
const FACTORY_WINDOW = 400

/** 取出某模块所有 mock 工厂的源码片段（`vi.mock("<spec>"...` / `vi.mock(import("<spec>")...`）。 */
function mockFactories(source: string, specifier: string): string[] {
  const markers = [
    `vi.mock("${specifier}"`,
    `vi.mock('${specifier}'`,
    `vi.mock(\`${specifier}\``,
    `vi.mock(import("${specifier}")`,
    `vi.mock(import('${specifier}')`,
  ]
  const factories: string[] = []
  for (const marker of markers) {
    for (let index = source.indexOf(marker); index >= 0; index = source.indexOf(marker, index + marker.length)) {
      const start = index + marker.length - 1
      factories.push(source.slice(start, start + FACTORY_WINDOW))
    }
  }
  return factories
}

/** 工厂是否保留了真实导出（importOriginal 展开或 vi.importActual）。 */
function keepsActualExports(factory: string): boolean {
  return /importOriginal|importActual|\.\.\.\s*await\s+import\(/.test(factory)
}

test("跨文件共享模块的 vi.mock 保留真实导出", () => {
  const offenders: string[] = []
  for (const file of readdirSync("tests").filter(name => name.endsWith(".test.ts"))) {
    const source = readFileSync(`tests/${file}`, "utf8")
    for (const specifier of SHARED_MODULES) {
      for (const factory of mockFactories(source, specifier)) {
        if (!keepsActualExports(factory)) offenders.push(`tests/${file}: ${specifier}`)
      }
    }
  }
  expect(
    offenders,
    `这些用例 mock 了跨文件共享的模块却没保留真实导出，会污染同一 worker 内的后续用例：\n${offenders.join("\n")}`,
  ).toEqual([])
})

test("扫描规则能区分部分 mock 与展开真实导出的 mock", () => {
  const partial = `vi.mock("@/lib/ssh", () => ({ isRemoteProject: mocks.isRemote }))`
  const complete = `vi.mock("@/lib/ssh", async importOriginal => ({ ...(await importOriginal()), isRemoteProject: vi.fn() }))`
  const completeWithActual = `vi.mock("@/lib/ssh", async () => ({ ...await vi.importActual("@/lib/ssh") }))`
  expect(mockFactories(partial, "@/lib/ssh").map(keepsActualExports)).toEqual([false])
  expect(mockFactories(complete, "@/lib/ssh").map(keepsActualExports)).toEqual([true])
  expect(mockFactories(completeWithActual, "@/lib/ssh").map(keepsActualExports)).toEqual([true])
})
