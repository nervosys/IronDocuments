// SPDX-License-Identifier: AGPL-3.0-or-later
import { chromium } from "playwright";
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";

const root = path.resolve(".");
const mime = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm" };
const server = http.createServer((request, response) => {
  if (request.url === "/favicon.ico") { response.writeHead(204); response.end(); return; }
  const file = path.resolve(root, `.${decodeURIComponent(request.url.split("?")[0])}`);
  if (!file.startsWith(root + path.sep)) { response.writeHead(403); response.end(); return; }
  fs.readFile(file, (error, data) => {
    response.writeHead(error ? 404 : 200, { "Content-Type": mime[path.extname(file)] || "application/octet-stream" });
    response.end(error ? "not found" : data);
  });
});
await new Promise((resolve) => server.listen(8140, "127.0.0.1", resolve));
let browser;
try {
  browser = await chromium.launch({ channel: process.env.IRON_BROWSER_CHANNEL || "msedge" });
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2 });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  await page.goto("http://127.0.0.1:8140/web/index.html");
  await page.waitForFunction(() => window.apdf !== undefined);
  await page.click("#newWorkbook");
  const navigationRevision=await page.evaluate(()=>window.apdf.act("get_revision").revision);
  const focused=()=>page.evaluate(()=>`${document.activeElement?.dataset.row}:${document.activeElement?.dataset.column}`);
  await page.locator('#cellGrid button[data-row="0"][data-column="0"]').focus();assert.equal(await page.locator('#cellGrid button[tabindex="0"]').count(),1);
  await page.keyboard.press('ArrowRight');assert.equal(await focused(),'0:1');assert.equal(await page.locator('#cellAddress').inputValue(),'B1');
  await page.keyboard.press('ArrowDown');assert.equal(await focused(),'1:1');await page.keyboard.press('Home');assert.equal(await focused(),'1:0');await page.keyboard.press('Control+End');assert.equal(await focused(),'19:7');await page.keyboard.press('ArrowRight');assert.equal(await focused(),'19:7');await page.keyboard.press('Control+Home');assert.equal(await focused(),'0:0');assert.deepEqual(await page.evaluate(()=>window.apdf.act('get_revision').revision),navigationRevision);
  await page.keyboard.press('Tab');assert.equal(await page.evaluate(()=>!!document.activeElement?.closest('#cellGrid table')),false);
  await page.fill('#cellValue','Draft text');await page.locator('#cellGrid button[data-row="0"][data-column="0"]').focus();await page.keyboard.press('ArrowRight');assert.equal(await focused(),'0:0');assert.equal(await page.locator('#cellAddress').inputValue(),'A1');assert.equal(await page.locator('#cellValue').inputValue(),'Draft text');assert.match(await page.locator('#status').textContent(),/discard/);await page.click('#cellDiscard');
  const edit = async (address,type,value) => { await page.fill("#cellAddress",address); await page.click("#cellGo"); await page.selectOption("#cellType",type); await page.fill("#cellValue",value); await page.click("#cellPreview"); assert.equal(await page.locator("#cellApply").isEnabled(),true,await page.locator("#status").textContent()); await page.click("#cellApply"); };
  await edit("A1","number","2"); await edit("A2","number","3"); await edit("B1","formula","SUM(A1:A2)");
  const cell = (row,column) => page.evaluate(({row,column})=>window.apdf.act("get_cell_region",{row,column,rows:1,columns:1}).cells[0],{row,column});
  assert.equal((await cell(0,1)).value.value,5);
  await edit("A1","number","4"); assert.equal((await cell(0,1)).value.value,7);
  await page.click("#undoEdit"); assert.equal((await cell(0,1)).value.value,5);
  await page.click("#redoEdit"); assert.equal((await cell(0,1)).value.value,7);
  await edit("C1","text","=SUM(A1:A2)"); assert.equal((await cell(0,2)).formula ?? null,null);
  await edit("D1","bool","TRUE"); assert.equal((await cell(0,3)).value.value,true);
  await page.fill("#cellValue","FALSE"); await page.click("#cellPreview");
  assert.match((await page.evaluate(()=>window.apdf.act("create",{kind:"document"}))).error,/discard/);
  await page.click("#cellDiscard");
  await page.evaluate(() => { const base_revision=window.apdf.act("get_revision").revision; return window.apdf.act("execute_transaction",{base_revision,commands:[{command:"set_cell",sheet:0,cell:{row:0,column:4,value:{type:"number",value:9},number_format:"0.00",href:"https://example.com"}}]}); });
  await edit("E1","number","10"); assert.equal((await cell(0,4)).number_format,"0.00"); assert.equal((await cell(0,4)).href,"https://example.com");
  await page.fill("#cellValue","11"); await page.click("#cellPreview");
  await page.evaluate(() => window.apdf.act("execute_transaction",{base_revision:window.apdf.act("get_revision").revision,commands:[{command:"set_cell",sheet:0,cell:{row:0,column:5,value:{type:"text",value:"Concurrent agent"}}}]}));
  await page.click("#cellApply"); assert.equal((await cell(0,4)).value.value,10); assert.equal(await page.locator("#cellValue").inputValue(),"11");
  await page.click("#cellRefresh"); await page.click("#cellPreview"); await page.click("#cellApply"); assert.equal((await cell(0,4)).value.value,11);
  await edit("E1","clear",""); assert.equal(await cell(0,4),undefined); await page.click("#undoEdit"); assert.equal((await cell(0,4)).href,"https://example.com");
  await page.fill("#cellAddress","A10000"); await page.click("#cellGo"); assert.equal(await page.locator("#cellGrid tbody tr").count(),20);
  await page.click("#rangeEditor summary");
  await page.fill("#rangeAddress","G1"); await page.fill("#rangePaste","2\t3\n4\t=SUM(G1:H1)"); await page.selectOption("#rangeMode","formulas");
  const base=await page.evaluate(()=>window.apdf.act("get_revision").revision);
  await page.click("#rangePreview"); assert.equal(await page.locator("#cellApply").isEnabled(),true); assert.deepEqual(await page.evaluate(()=>window.apdf.act("get_revision").revision),base);
  await page.click("#cellApply"); assert.equal((await cell(1,7)).value.value,5); assert.equal((await cell(1,6)).value.value,4);
  await page.click("#undoEdit"); assert.equal(await cell(0,6),undefined); assert.equal(await cell(1,7),undefined);
  await page.click("#redoEdit"); assert.equal((await cell(1,7)).value.value,5);
  await page.fill("#rangeAddress","G1:H2"); await page.click("#rangeClear"); assert.equal(await page.locator("#cellApply").isEnabled(),true); await page.click("#cellApply"); assert.equal(await cell(0,6),undefined); assert.equal(await cell(1,7),undefined);
  await page.click("#undoEdit"); assert.equal((await cell(1,7)).formula,"SUM(G1:H1)");
  await page.fill("#rangeAddress","J1"); await page.fill("#rangePaste","=1+2\t001"); await page.selectOption("#rangeMode","text"); await page.click("#rangePreview"); await page.click("#cellApply"); assert.equal((await cell(0,9)).value.value,"=1+2"); assert.equal((await cell(0,10)).value.value,"001");
  await page.fill("#rangeAddress","G1"); await page.fill("#rangePaste","1\t2\n3"); await page.click("#rangePreview"); assert.equal(await page.locator("#cellApply").isEnabled(),false); assert.match(await page.locator("#status").textContent(),/rectangular/); await page.click("#cellDiscard");
  await page.fill("#rangeAddress","E1"); await page.fill("#rangePaste","12\t13"); await page.selectOption("#rangeMode","typed"); await page.click("#rangePreview");
  await page.evaluate(()=>window.apdf.act("execute_transaction",{base_revision:window.apdf.act("get_revision").revision,commands:[{command:"set_cell",sheet:0,cell:{row:2,column:0,value:{type:"text",value:"Range concurrency"}}}]}));
  await page.click("#cellApply"); assert.equal((await cell(0,4)).value.value,11); assert.equal(await page.locator("#rangePaste").inputValue(),"12\t13");
  await page.click("#cellRefresh"); await page.click("#rangePreview"); await page.click("#cellApply"); assert.equal((await cell(0,4)).value.value,12); assert.equal((await cell(0,4)).href,"https://example.com");
  const downloadEvent=page.waitForEvent("download"); await page.evaluate(()=>{window.showSaveFilePicker=undefined;}); await page.click("#save"); const download=await downloadEvent; const bytes=fs.readFileSync(await download.path()); await page.click("#confirmSave");
  await page.setInputFiles("#file",{name:"range.adf",mimeType:"application/octet-stream",buffer:bytes}); await page.waitForFunction(()=>window.apdf.act("get_cell_region",{row:0,column:4,rows:1,columns:1}).cells[0]?.value.value===12);
  assert.equal((await cell(1,7)).value.value,5); await page.click("#editCells"); await page.click("#undoEdit"); assert.equal((await cell(0,4)).value.value,11); assert.equal((await cell(0,4)).href,"https://example.com");
  await page.fill("#rangeAddress","G1"); await page.fill("#rangePaste","2\t3\n4\t=SUM(G1:H1)"); await page.selectOption("#rangeMode","formulas"); await page.click("#rangePreview"); assert.equal(await page.locator("#cellApply").isEnabled(),false); await page.click("#cellDiscard");
  fs.mkdirSync("web/.qa",{recursive:true}); await page.screenshot({path:"web/.qa/workbook-phone.png"});
  assert.deepEqual(errors,[]); console.log("Workbook browser checks passed");
} finally {
  if (browser) await browser.close();
  await new Promise((resolve) => server.close(resolve));
}
