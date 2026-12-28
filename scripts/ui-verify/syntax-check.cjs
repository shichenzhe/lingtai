// 脚本语法门：对目录下全部 .js / .cjs 逐个 node --check，返回坏文件清单。
//
// node --check 对带 import 的 .js 不报错（Node 26.7.0 实测恒回 0），这类
// 文件复制成 .mjs 再查才可信。cargo 侧只执行跑批器的自检、不查前端脚本
// 的语法，前端脚本的语法错误在浏览器里是整页空白——放到这里拦，不必等
// 构建完、套件跑到一半。
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");

const SCRIPT = /\.(?:js|cjs|mjs)$/;

function walk(dir) {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) return e.name === "node_modules" ? [] : walk(p);
    return SCRIPT.test(e.name) ? [p] : [];
  });
}

/** 返回坏文件清单（空数组 = 全部可解析）；每项「路径：SyntaxError …」。 */
function checkScriptSyntax(dirs) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "lingtai-ui-syn."));
  const bad = [];
  try {
    for (const f of dirs.flatMap(walk)) {
      const esm = /^\s*(?:import|export)\b/m.test(fs.readFileSync(f, "utf8"));
      const target = esm ? path.join(tmp, path.basename(f) + ".mjs") : f;
      if (esm) fs.copyFileSync(f, target);
      const r = spawnSync(process.execPath, ["--check", target], { encoding: "utf8" });
      if (r.status === 0) continue;
      const why = (r.stderr || "").split("\n").find((l) => /SyntaxError/.test(l));
      bad.push(`${f}：${why ? why.trim() : `node --check 退出码 ${r.status}`}`);
    }
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
  return bad;
}

module.exports = { checkScriptSyntax };
