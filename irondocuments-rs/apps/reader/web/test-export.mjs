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
await new Promise((resolve) => server.listen(8141, "127.0.0.1", resolve));
let browser;
try {
  browser = await chromium.launch({ channel: process.env.IRON_BROWSER_CHANNEL || "msedge" });
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2 });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  await page.goto("http://127.0.0.1:8141/web/index.html");
  await page.waitForFunction(() => window.apdf !== undefined);
  await page.click("#newWorkbook");
  await page.evaluate(()=>window.apdf.act("execute_transaction",{base_revision:window.apdf.act("get_revision").revision,commands:[{command:"set_cell",sheet:0,cell:{row:0,column:0,value:{type:"number",value:2},number_format:"0.00",href:"https://example.com"}},{command:"set_cell",sheet:0,cell:{row:0,column:1,value:{type:"empty"},formula:"A1*3"}},{command:"recalculate"}]}));
  const revision=await page.evaluate(()=>window.apdf.act("get_revision").revision);
  const native=await page.evaluate(()=>window.apdf.act("prepare_save"));
  await page.click("#editCells"); await page.fill("#cellValue","99");
  await page.click("#exportOpen"); await page.selectOption("#exportFormat","csv"); await page.click("#exportPrepare");
  assert.match(await page.locator("#exportSummary").textContent(),/Unapplied drafts are excluded/);
  await page.evaluate(()=>{window.showSaveFilePicker=undefined;});
  const csvEvent=page.waitForEvent("download");await page.click("#exportDeliver");const csv=await csvEvent;assert.equal(csv.suggestedFilename(),"document.csv");assert.equal(fs.readFileSync(await csv.path(),'utf8'),"2,6\r\n");
  assert.equal(await page.locator("#cellValue").inputValue(),"99");assert.equal(await page.evaluate(()=>window.apdf.isDirty()),true);assert.deepEqual(await page.evaluate(()=>window.apdf.act("get_revision").revision),revision);
  await page.click("#exportOpen");await page.click("#exportPrepare");
  assert.equal(await page.locator("#exportSheetLabel").isVisible(),false);
  fs.mkdirSync("web/.qa",{recursive:true});await page.screenshot({path:"web/.qa/export-phone.png"});
  const xlsxEvent=page.waitForEvent("download");await page.click("#exportDeliver");const xlsx=await xlsxEvent;const bytes=fs.readFileSync(await xlsx.path());assert.equal(bytes.subarray(0,2).toString(),'PK');fs.writeFileSync("web/.qa/export.xlsx",bytes);
  const reopened=await context.newPage();reopened.on("pageerror",e=>errors.push(String(e)));await reopened.goto("http://127.0.0.1:8141/web/index.html");await reopened.waitForFunction(()=>window.apdf);await reopened.setInputFiles("#file",{name:"export.xlsx",mimeType:"application/octet-stream",buffer:bytes});
  await reopened.waitForFunction(()=>window.apdf.act("get_cell_region",{rows:1,columns:2}).cells?.length===2);const cells=await reopened.evaluate(()=>window.apdf.act("get_cell_region",{rows:1,columns:2}).cells);assert.equal(cells[0].value.value,2);assert.equal(cells[0].number_format,'0.00');assert.equal(cells[0].href,'https://example.com');assert.equal(cells[1].formula,'A1*3');assert.equal(cells[1].value.value,6);
  // Cancellation and failed writes retain both the snapshot and native state.
  await page.click("#exportOpen");await page.click("#exportPrepare");await page.evaluate(()=>{window.showSaveFilePicker=async()=>{throw Object.assign(new Error('cancel'),{name:'AbortError'});};});await page.click("#exportDeliver");await page.waitForFunction(()=>document.getElementById('exportSummary').textContent.includes('cancelled'));assert.equal(await page.locator("#exportDeliver").isEnabled(),true);
  await page.evaluate(()=>{window.exportAborted=false;window.showSaveFilePicker=async()=>({createWritable:async()=>({write:async()=>{throw new Error('disk full');},close:async()=>{},abort:async()=>{window.exportAborted=true;}})});});await page.click("#exportDeliver");await page.waitForFunction(()=>window.exportAborted);assert.match(await page.locator("#exportSummary").textContent(),/disk full/);
  await page.evaluate(()=>{window.exportWritten=0;window.exportClosed=false;window.showSaveFilePicker=async()=>({createWritable:async()=>({write:async bytes=>{window.exportWritten=bytes.length;},close:async()=>{window.exportClosed=true;}})});});await page.click("#exportDeliver");await page.waitForFunction(()=>window.exportClosed);assert.equal(await page.evaluate(()=>window.exportWritten),bytes.length);
  assert.deepEqual(await page.evaluate(()=>window.apdf.act("get_revision").revision),revision);assert.equal(await page.evaluate(()=>window.apdf.isDirty()),true);
  const acknowledged=await page.evaluate(token=>window.apdf.act("acknowledge_save",{token}),native.token);assert.equal(acknowledged.acknowledged,true);await page.click("#cellDiscard");await page.click("#undoEdit");assert.equal(await page.evaluate(()=>window.apdf.act("get_cell_region",{rows:1,columns:2}).cells.length),0);
  // The same unified export panel delivers prose formats and refuses XLSX for prose.
  await reopened.setInputFiles("#file",{name:'report.md',mimeType:'text/markdown',buffer:Buffer.from('# Report\n\nBody text.\n')});await reopened.waitForFunction(()=>window.apdf.act('get_blocks').blocks?.length===2);
  await reopened.evaluate(()=>{window.showSaveFilePicker=undefined;});
  for(const format of ['docx','markdown','html','text']){await reopened.click('#exportOpen');await reopened.selectOption('#exportFormat',format);await reopened.click('#exportPrepare');assert.equal(await reopened.locator('#exportDeliver').isEnabled(),true);const event=reopened.waitForEvent('download');await reopened.click('#exportDeliver');const download=await event;assert.ok(fs.readFileSync(await download.path()).length>0);}
  await reopened.click('#exportOpen');await reopened.selectOption('#exportFormat','xlsx');await reopened.click('#exportPrepare');assert.equal(await reopened.locator('#exportDeliver').isEnabled(),false);assert.match(await reopened.locator('#exportSummary').textContent(),/no typed workbook/);await reopened.click('#exportClose');
  await reopened.evaluate(()=>{window.apdf.act('create',{kind:'spreadsheet'});window.apdf.act('execute_transaction',{base_revision:window.apdf.act('get_revision').revision,commands:[{command:'set_cell',sheet:0,cell:{row:0,column:0,value:{type:'text',value:'001  spaced\ttext\n<&>'},href:'https://example.com/a?x=1&y=2'}},{command:'set_cell',sheet:0,cell:{row:0,column:1,value:{type:'number',value:7.25},number_format:'0.00'}},{command:'set_cell',sheet:0,cell:{row:1,column:0,value:{type:'bool',value:true}}}]});});
  fs.writeFileSync('web/.qa/literal.adf',Buffer.from(await reopened.evaluate(()=>window.apdf.act('prepare_save').bytes)));
  const odsRevision=await reopened.evaluate(()=>window.apdf.act('get_revision').revision);
  await reopened.click('#exportOpen');await reopened.selectOption('#exportFormat','ods');await reopened.click('#exportPrepare');assert.equal(await reopened.locator('#exportDeliver').isEnabled(),true);assert.match(await reopened.locator('#exportSummary').textContent(),/editable typed workbooks/);
  const odsEvent=reopened.waitForEvent('download');await reopened.click('#exportDeliver');const ods=await odsEvent;assert.equal(ods.suggestedFilename(),'document.ods');const odsBytes=fs.readFileSync(await ods.path());fs.writeFileSync('web/.qa/export.ods',odsBytes);assert.deepEqual(await reopened.evaluate(()=>window.apdf.act('get_revision').revision),odsRevision);assert.equal(await reopened.evaluate(()=>window.apdf.isDirty()),true);
  const odsReader=await context.newPage();odsReader.on('pageerror',e=>errors.push(String(e)));await odsReader.goto('http://127.0.0.1:8141/web/index.html');await odsReader.waitForFunction(()=>window.apdf);await odsReader.setInputFiles('#file',{name:'literal.ods',mimeType:'application/octet-stream',buffer:odsBytes});await odsReader.waitForFunction(()=>window.apdf.act('export',{to:'text'}).content?.includes('7.25'));const typedOds=await odsReader.evaluate(()=>window.apdf.act('get_cell_region',{rows:2,columns:2}));assert.equal(typedOds.cells[0].value.type,'text');assert.equal(typedOds.cells[0].value.value,'001  spaced\ttext\n<&>');assert.equal(typedOds.cells[0].href,'https://example.com/a?x=1&y=2');assert.equal(typedOds.cells[1].value.value,7.25);assert.equal(typedOds.cells[1].number_format,'0.00');assert.equal(typedOds.cells[2].value.value,true);
  await odsReader.click('#editCells');await odsReader.fill('#cellAddress','B1');await odsReader.click('#cellGo');await odsReader.fill('#cellValue','8.5');await odsReader.click('#cellPreview');await odsReader.click('#cellApply');assert.equal((await odsReader.evaluate(()=>window.apdf.act('get_cell_region',{row:0,column:1,rows:1,columns:1}))).cells[0].value.value,8.5);await odsReader.click('#undoEdit');assert.equal((await odsReader.evaluate(()=>window.apdf.act('get_cell_region',{row:0,column:1,rows:1,columns:1}))).cells[0].value.value,7.25);
  await odsReader.click('#redoEdit');const odsNative=await odsReader.evaluate(()=>window.apdf.act('prepare_save'));await odsReader.evaluate(token=>window.apdf.act('acknowledge_save',{token}),odsNative.token);
  await odsReader.setInputFiles('#file',{name:'edited-ods.adf',mimeType:'application/octet-stream',buffer:Buffer.from(odsNative.bytes)});await odsReader.waitForFunction(()=>window.apdf.act('get_cell_region',{row:0,column:1,rows:1,columns:1}).cells?.[0]?.value.value===8.5);await odsReader.click('#editCells');await odsReader.click('#undoEdit');assert.equal((await odsReader.evaluate(()=>window.apdf.act('get_cell_region',{row:0,column:1,rows:1,columns:1}))).cells[0].value.value,7.25);
  await reopened.evaluate(()=>window.apdf.act('execute_transaction',{base_revision:window.apdf.act('get_revision').revision,commands:[{command:'set_cell',sheet:0,cell:{row:2,column:0,value:{type:'number',value:2},formula:'1+1'}}]}));await reopened.click('#exportOpen');await reopened.selectOption('#exportFormat','ods');await reopened.click('#exportPrepare');assert.equal(await reopened.locator('#exportDeliver').isEnabled(),true);assert.doesNotMatch(await reopened.locator('#exportSummary').textContent(),/formulas are not implemented/);await reopened.click('#exportClose');
  const merged=await context.newPage();merged.on('pageerror',e=>errors.push(String(e)));await merged.goto('http://127.0.0.1:8141/web/index.html');await merged.waitForFunction(()=>window.apdf);await merged.setInputFiles('#file',{name:'merged.ods',mimeType:'application/octet-stream',buffer:fs.readFileSync('web/fixtures/merged.ods')});await merged.waitForFunction(()=>window.apdf.act('get_cell_region').merges?.length===1);
  await merged.click('#editCells');assert.equal(await merged.locator('#cellGrid td[data-merge="A1:B2"]').getAttribute('rowspan'),'2');assert.equal(await merged.locator('#cellGrid td[data-merge="A1:B2"]').getAttribute('colspan'),'2');assert.equal(await merged.locator('#cellPreview').isEnabled(),false);await merged.click('#rangeEditor summary');await merged.fill('#rangeAddress','A1');await merged.fill('#rangePaste','bad');await merged.click('#rangePreview');assert.equal(await merged.locator('#cellApply').isEnabled(),false);assert.match(await merged.locator('#status').textContent(),/merged cells/);await merged.click('#cellDiscard');
  await merged.locator('#cellGrid button[data-row="0"][data-column="0"]').focus();await merged.keyboard.press('ArrowRight');assert.equal(await merged.locator('#cellAddress').inputValue(),'C1');await merged.keyboard.press('ArrowDown');assert.equal(await merged.locator('#cellAddress').inputValue(),'C2');await merged.keyboard.press('ArrowLeft');assert.equal(await merged.locator('#cellAddress').inputValue(),'A1');await merged.keyboard.press('ArrowRight');assert.equal(await merged.locator('#cellAddress').inputValue(),'C2');
  await merged.fill('#cellAddress','B2');await merged.click('#cellGo');assert.equal(await merged.locator('#cellGrid td[data-merge="A1:B2"]').getAttribute('rowspan'),'1');assert.match(await merged.locator('#cellGrid td[data-merge="A1:B2"]').textContent(),/anchor outside visible cells/);assert.match(await merged.locator('#cellGrid td[data-merge="A1:B2"]').textContent(),/Partial view/);
  await merged.fill('#cellAddress','A1');await merged.click('#cellGo');fs.mkdirSync('web/.qa',{recursive:true});await merged.screenshot({path:'web/.qa/merged-grid-phone.png'});
  const inspected=await merged.evaluate(async()=>{const {renderGrid}=await import('./grid.js');const target=document.createElement('div');renderGrid(target,{name:'Hidden-row inspection',row_indices:[0,2],column_indices:[0,1],merges:[{first_row:0,first_column:0,last_row:2,last_column:1}],cells:[{row:0,column:0,value:{type:'text',value:'Anchor'}},{row:2,column:1,value:{type:'text',value:'<img src=x onerror=alert(1)>'}}]},()=>{});return {span:target.querySelector('td').rowSpan,partial:target.textContent.includes('Partial view'),safe:target.querySelectorAll('img').length===0,covered:target.querySelector('details pre').textContent};});assert.equal(inspected.span,2);assert.equal(inspected.partial,true);assert.equal(inspected.safe,true);assert.match(inspected.covered,/<img/);
  await merged.fill('#cellAddress','C2');await merged.click('#cellGo');await merged.fill('#cellValue','9');await merged.click('#cellPreview');await merged.click('#cellApply');assert.equal((await merged.evaluate(()=>window.apdf.act('get_cell_region',{row:1,column:2,rows:1,columns:1}))).cells[0].value.value,9);
  await merged.click('#exportOpen');await merged.selectOption('#exportFormat','ods');await merged.click('#exportPrepare');await merged.evaluate(()=>{window.showSaveFilePicker=undefined;});const mergedEvent=merged.waitForEvent('download');await merged.click('#exportDeliver');const mergedDownload=await mergedEvent;fs.writeFileSync('web/.qa/merged-export.ods',fs.readFileSync(await mergedDownload.path()));
  const mergedNative=await merged.evaluate(()=>window.apdf.act('prepare_save'));await merged.evaluate(token=>window.apdf.act('acknowledge_save',{token}),mergedNative.token);await merged.setInputFiles('#file',{name:'merged.adf',mimeType:'application/octet-stream',buffer:Buffer.from(mergedNative.bytes)});await merged.waitForFunction(()=>window.apdf.act('get_cell_region').merges?.length===1);assert.equal((await merged.evaluate(()=>window.apdf.act('get_cell_region'))).cells.length,2);
  assert.deepEqual(errors,[]);console.log('Export downloads, native state, draft preservation, picker cancellation/failure/completion and XLSX reopen passed');
} finally {
  if (browser) await browser.close();
  await new Promise((resolve) => server.close(resolve));
}
