import test from "node:test";
import assert from "node:assert/strict";
import { findFileLinksInLine, linksOnRow, shellDirectory, trackDirectories } from "../src/features/terminal/terminalLinks.ts";

test("reports the complete path across Windows, POSIX, quoted and traceback locations", () => {
  for (const [text, path] of [
    ["错误 D:\\前端 web\\src\\首页.ts:42:9", "D:\\前端 web\\src\\首页.ts"],
    ["at fn (/projects/my app/a.jsx:42:2)", "/projects/my app/a.jsx"],
    ["'foo bar.ts':42", "foo bar.ts"],
    ["src/测试 目录/index.ts:42", "src/测试 目录/index.ts"],
    ['  File "src/hello world.py", line 42, in load', "src/hello world.py"],
  ]) {
    const found = findFileLinksInLine(text);
    assert.equal(found.length, 1);
    assert.equal(found[0].rawPath, path);
    assert.equal(found[0].line, 42);
  }
  assert.deepEqual(findFileLinksInLine("https://example.com/src/x.ts:42"), []);
  assert.deepEqual(findFileLinksInLine("a.ts:1:3 b.py:4").map(m => m.line), [1, 4]);
});

test("wide glyphs and soft wraps use xterm cells on both physical rows", () => {
  const rows = [["错", "", " ", ..."src/i"], [..."ndex.ts:"], [..."42"]];
  const buffer = {getLine(y) {
    return rows[y] && {isWrapped:y > 0, getCell(x) {
      const ch = rows[y][x];
      return {getWidth:()=>ch === "" ? 0 : ch === "错" ? 2 : 1, getChars:()=>ch??""};
    }};
  }};
  for (let y = 0; y < rows.length; y++) {
    const [link] = linksOnRow(buffer, y, 8);
    assert.equal(link.rawPath, "src/index.ts");
    assert.deepEqual(link.range, {start:{x:4,y:1},end:{x:2,y:3}});
  }
});

test("shell integration directories stay attached to the lines produced before and after cd", () => {
  assert.equal(shellDirectory(7,"file:///D:/my%20app"),"D:/my app");
  assert.equal(shellDirectory(9,'9;"D:\\foo"'),"D:\\foo");
  assert.equal(shellDirectory(633,"P;Cwd=/work/a\\x20b"),"/work/a b");
  const callbacks = {};
  let line = 1;
  const term = {
    buffer: {active: {type:"normal",getLine:y=>({translateToString:()=>y===20?"PS D:\\new dir> dir":""})}},
    parser: {registerOscHandler(code,fn){callbacks[code]=fn;return {dispose(){}};}},
    registerMarker:()=>({line,dispose(){}}),
  };
  const dirs = trackDirectories(term);
  callbacks[7]("file:///repo");
  line = 12;
  callbacks[7]("file:///repo/sub");
  assert.equal(dirs.at(16),"/repo/sub");
  assert.equal(dirs.at(11),"/repo");
  assert.equal(dirs.at(25),"D:\\new dir");
  assert.equal(dirs.at(0),undefined);
  dirs.dispose();
});
