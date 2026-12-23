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
  const seen = [];
  const dirs = trackDirectories(term, dir => seen.push(dir));
  callbacks[7]("file:///repo");
  line = 12;
  callbacks[7]("file:///repo/sub");
  assert.equal(dirs.at(16),"/repo/sub");
  assert.equal(dirs.at(11),"/repo");
  assert.equal(dirs.at(25),"D:\\new dir");
  assert.equal(dirs.at(0),undefined);
  Object.assign(term.buffer.active, {baseY:10,cursorY:10});
  dirs.checkPrompt();
  dirs.checkPrompt();
  term.buffer.active.type = "alternate";
  callbacks[7]("file:///wrong");
  assert.deepEqual(seen, ["/repo", "/repo/sub", "D:\\new dir"]);
  dirs.dispose();
});

test("AI output links multiple files independently without requiring line numbers", () => {
  const text = "控制台：src/QuotaPaw.Desktop/Live2DConsoleWindow.cs、src/QuotaPaw.Desktop/PetWindow.cs 和 tests/QuotaPaw.Core.Tests/Live2DTests.cs:42";
  const matches = findFileLinksInLine(text);
  assert.deepEqual(matches.map(m => [m.rawPath, m.line]), [
    ["src/QuotaPaw.Desktop/Live2DConsoleWindow.cs", 1],
    ["src/QuotaPaw.Desktop/PetWindow.cs", 1],
    ["tests/QuotaPaw.Core.Tests/Live2DTests.cs", 42],
  ]);
  assert.equal(text.slice(matches[1].startIndex, matches[1].endIndex), matches[1].rawPath);
  assert.deepEqual(findFileLinksInLine("src/a.cs src/b.cs:17:2").map(m => m.rawPath), ["src/a.cs", "src/b.cs"]);
});

test("plain paths handle Windows, Markdown, CJK and quoted spaces", () => {
  for (const [text, path] of [
    [String.raw`D:\repo\src\Main.xaml.cs`, String.raw`D:\repo\src\Main.xaml.cs`],
    ["`src/QuotaPaw.Desktop/Live2DView.cs`。", "src/QuotaPaw.Desktop/Live2DView.cs"],
    ["查看（./源码/组件.tsx）", "./源码/组件.tsx"],
    ['"my folder/Hello World.cs"', "my folder/Hello World.cs"],
    ["README.md", "README.md"],
    ["[控制台](src/ui/App.cs#L23)", "src/ui/App.cs"],
  ]) {
    const found = findFileLinksInLine(text);
    assert.deepEqual(found.map(m => m.rawPath), [path], text);
    assert.equal(found[0].line, text.includes("#L") ? 23 : 1);
  }
});

test("URLs, dotted prose and directory names do not turn into file previews", () => {
  for (const text of ["https://example.com/src/App.cs", "https://example.org/a/README.md:5",
    "see example.com or System.Windows.Media", "v2.0.1", "src/QuotaPaw.Desktop/", "user@foo.rs",
    "https://host.test/?path=src/a.ts", "file://server/share/a.cs"]) {
    assert.deepEqual(findFileLinksInLine(text), [], text);
  }
});

test("source locations inside quotes, C# diagnostics and local file URIs", () => {
  for (const [text, path, line] of [
    ["`src/App.cs:42`", "src/App.cs", 42],
    ['"src/App.cs:31:5"', "src/App.cs", 31],
    ["'file name.cs'#L13", "file name.cs", 13],
    ["App.cs(32,7): error CS0001", "App.cs", 32],
    ["src/App.cs:line 28", "src/App.cs", 28],
    [String.raw`C:\work\my files\view.cs`, String.raw`C:\work\my files\view.cs`, 1],
    ["file:///D:/my%20files/App.cs#L5", "D:/my files/App.cs", 5],
    ["[App.cs](src/ui/App.cs#L22)", "src/ui/App.cs", 22],
  ]) {
    assert.deepEqual(findFileLinksInLine(text).map(m => [m.rawPath,m.line]), [[path,line]], text);
  }
  assert.equal(findFileLinksInLine("App.cs(32,7)")[0].col, 7);
});

test("external and malformed links cannot fall back to a misleading local filename", () => {
  for (const input of ["[App.cs](https://example.com/App.cs)", "file://server/share/a.cs",
    "file:///D:/bad%XX/a.ts", "file:///D:/bad%00/a.ts", "https://host/path?q=file:///D:/x.cs",
    "file:////server/share/file.cs", "ftp://host/path/file.cs:22"]) {
    assert.deepEqual(findFileLinksInLine(input), [], input);
  }
});
