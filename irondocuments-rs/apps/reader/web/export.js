// SPDX-License-Identifier: AGPL-3.0-or-later
const formats = {
  ods: {extension:'ods',mime:'application/vnd.oasis.opendocument.spreadsheet',note:'ODS exports literal typed cells, links, visibility and validated merge ranges. Number formats built from digit places, grouping, percent signs, literal text, currency symbols and date or time fields are preserved. Conditions, colours, fractions, scientific notation, elapsed time, text formats, error cells and sheet-scoped names are refused. Supported literal ODS files reopen as editable typed workbooks; unsupported ODS features retain document reading only. Native history and unsupported source package objects are not preserved.'},
  xlsx: {extension:'xlsx',mime:'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',note:'XLSX exports modeled workbook fields, including typed cells, cached formulas and sheet structure. Charts, macros, pivots, unsupported package parts and native edit history are not preserved.'},
  csv: {extension:'csv',mime:'text/csv;charset=utf-8',note:'CSV exports the selected visible sheet with cached formula values. Hidden rows and columns, types, formatting, links and history are not preserved.'},
  docx: {extension:'docx',mime:'application/vnd.openxmlformats-officedocument.wordprocessingml.document',note:'DOCX exports supported prose, headings, lists and tables. Unsupported modeled content is refused; original package parts and native edit history are not preserved.'},
  markdown: {extension:'md',mime:'text/markdown;charset=utf-8',note:'Markdown exports supported textual content. Original layout, workbook types and native edit history are not preserved.'},
  html: {extension:'html',mime:'text/html;charset=utf-8',note:'HTML exports supported content as a standalone file. Original package parts and native edit history are not preserved.'},
  text: {extension:'txt',mime:'text/plain;charset=utf-8',note:'Plain text omits formatting, document structure and native edit history.'}
};
export class ExportPanel {
  constructor({act,status,hasDrafts}) {
    Object.assign(this,{act,status,hasDrafts});
    for(const id of ['exportDialog','exportFormat','exportSheet','exportSummary','exportDeliver'])this[id]=document.getElementById(id);
    document.getElementById('exportOpen').onclick=()=>this.open();
    document.getElementById('exportPrepare').onclick=()=>this.prepare();
    document.getElementById('exportClose').onclick=()=>this.reset();
    this.exportDialog.addEventListener('cancel',()=>this.invalidate());
    this.exportFormat.onchange=()=>{this.invalidate();this.showFormat();};
    this.exportSheet.onchange=()=>this.invalidate();
    this.exportDeliver.onclick=()=>this.deliver();
  }
  invalidate(){this.pending=null;this.exportDeliver.disabled=true;this.exportSummary.textContent='';}
  reset(){this.invalidate();if(this.exportDialog.open)this.exportDialog.close();}
  open(){
    this.invalidate();
    const view=this.act('get_cell_region',{rows:1,columns:1});
    this.exportSheet.replaceChildren();
    if(!view.error){for(const sheet of view.sheets){const option=document.createElement('option');option.value=sheet.index;option.textContent=sheet.name;this.exportSheet.append(option);}this.exportFormat.value='xlsx';}
    else this.exportFormat.value='markdown';
    this.showFormat();this.exportDialog.showModal();
  }
  showFormat(){document.getElementById('exportSheetLabel').hidden=this.exportFormat.value!=='csv';this.exportSummary.textContent=formats[this.exportFormat.value].note;}
  prepare(){
    this.invalidate();const format=this.exportFormat.value;
    if(format==='csv' && !this.exportSheet.value){this.exportSummary.textContent='No visible worksheet is available for CSV export.';return;}
    const result=this.act('export',{to:format,...(format==='csv'?{sheet:Number(this.exportSheet.value)}:{})});
    if(result.error){this.exportSummary.textContent=result.error;return;}
    const bytes=result.bytes?new Uint8Array(result.bytes):new TextEncoder().encode(result.content);
    this.pending={bytes,format,revision:result.revision};this.exportDeliver.disabled=false;
    this.exportSummary.textContent=[formats[format].note,...(result.warnings||[]),`${bytes.length.toLocaleString()} bytes prepared from committed content. Delivery writes this frozen snapshot; prepare again to include later edits.`,this.hasDrafts()?'Unapplied drafts are excluded and remain in the editor.':'','Exchange export keeps the native document unsaved and retains its history and recovery checkpoints.'].filter(Boolean).join('\n\n');
  }
  async deliver(){
    const snapshot=this.pending;if(!snapshot)return;
    this.exportDeliver.disabled=true;
    const {extension,mime}=formats[snapshot.format];let writable;
    try {
      if(typeof window.showSaveFilePicker==='function'){
        const handle=await window.showSaveFilePicker({suggestedName:`document.${extension}`});
        writable=await handle.createWritable();await writable.write(snapshot.bytes);await writable.close();writable=null;
        this.status.textContent=`Exported ${snapshot.format.toUpperCase()} snapshot. Native edits and history retained.`;
      } else {
        const url=URL.createObjectURL(new Blob([snapshot.bytes],{type:mime}));
        try{const link=Object.assign(document.createElement('a'),{href:url,download:`document.${extension}`});link.click();}finally{setTimeout(()=>URL.revokeObjectURL(url),1000);}
        this.status.textContent=`${snapshot.format.toUpperCase()} snapshot download started. Native edits and history retained.`;
      }
      this.reset();
    }catch(error){if(writable && typeof writable.abort==='function')await writable.abort().catch(()=>{});this.exportSummary.textContent=error.name==='AbortError'?'Export cancelled. Prepared snapshot and native edits retained.':`Export failed: ${error.message}. Native edits retained.`;}
    finally{if(this.pending)this.exportDeliver.disabled=false;}
  }
}
