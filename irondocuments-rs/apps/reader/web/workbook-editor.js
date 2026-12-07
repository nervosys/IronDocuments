// SPDX-License-Identifier: AGPL-3.0-or-later
import { clearRegion, pasteRegion, rangeCommands } from "./range-draft.js";
import { address, renderGrid } from "./grid.js";
const describe = cell => cell ? JSON.stringify(cell, null, 2) : "(Absent)";
export class WorkbookEditor {
  constructor({act, render, status}) {
    Object.assign(this, {act, render, status, row:0, column:0, sheet:undefined, dirty:false});
    this.panel = document.getElementById("cellEditor");
    for (const id of ["cellAddress", "cellType", "cellValue", "cellHidden", "cellSheet", "cellRecalculate", "cellGrid", "cellReview", "cellApply", "rangeAddress", "rangePaste", "rangeMode"]) this[id] = document.getElementById(id);
    document.getElementById("editCells").onclick = () => this.open();
    document.getElementById("cellGo").onclick = () => {
      if (this.hasDraft()) return this.say("Apply or discard the cell draft before navigating.");
      const match = /^([A-Z]{1,3})([1-9][0-9]*)$/.exec(this.cellAddress.value.trim().toUpperCase());
      if (!match) return this.say("Enter an A1 cell address.");
      const column = [...match[1]].reduce((n,c)=>n*26+c.charCodeAt(0)-64,0)-1, row=Number(match[2])-1;
      if (column>=16384 || row>=1048576) return this.say("Cell address exceeds workbook bounds.");
      Object.assign(this,{row,column}); this.refresh();
    };
    for (const control of [this.cellType,this.cellValue,this.cellRecalculate,this.rangeAddress,this.rangePaste,this.rangeMode]) control.oninput=()=>{this.dirty=true;this.invalidate();};
    this.cellHidden.onchange=()=>{if(this.hasDraft()){this.cellHidden.checked=!this.cellHidden.checked;return this.say("Discard the draft before changing inspection.");}this.sheet=undefined;this.refresh();};
    this.cellSheet.onchange=()=>{if(this.hasDraft()){this.cellSheet.value=String(this.sheet);return this.say("Discard the draft before changing sheets.");}this.sheet=Number(this.cellSheet.value);this.row=this.column=0;this.refresh();};
    document.getElementById("cellPreview").onclick=()=>this.preview();
    document.getElementById("cellRefresh").onclick=()=>this.refresh(true);
    document.getElementById("cellDiscard").onclick=()=>{this.dirty=false;this.refresh();};
    this.cellApply.onclick=()=>this.commit();
    document.getElementById("rangePreview").onclick=()=>this.previewRange(false);
    document.getElementById("rangeClear").onclick=()=>this.previewRange(true);
  }
  say(text){this.status.textContent=text;}
  hasDraft(){return this.dirty || !!this.pending;}
  invalidate(){this.pending=null;this.cellApply.disabled=true;this.cellReview.textContent="";}
  reset(){this.dirty=false;this.invalidate();this.view=null;this.sheet=undefined;this.row=this.column=0;this.rangePaste.value="";this.rangeAddress.value="A1";this.panel.hidden=true;}
  open(){document.getElementById("blockEditor").hidden=true;this.panel.hidden=false;if(!this.hasDraft())this.refresh();}
  refresh(preserve=false){
    const view=this.act("get_cell_region",{...(this.sheet===undefined?{}:{sheet:this.sheet}),row:this.row,column:this.column,include_hidden:this.cellHidden.checked});
    if(view.error)return this.say(view.error);
    const head=view.revision?.head;
    if(head && (!Number.isSafeInteger(head.counter)||!Number.isSafeInteger(head.actor)))return this.say("Workbook identifiers exceed browser editing precision.");
    this.view=view;this.sheet=view.sheet;this.invalidate();
    this.cellSheet.replaceChildren(...view.sheets.map(s=>{const o=document.createElement("option");o.value=s.index;o.textContent=s.name+(s.hidden?" [Hidden]":"");return o;}));this.cellSheet.value=String(view.sheet);
    this.gridPlan=renderGrid(this.cellGrid,view,(row,column)=>{if(this.hasDraft()){this.say("Apply or discard the cell draft before selecting another cell.");return false;}this.row=row;this.column=column;this.load();return true;});
    this.load(preserve);
  }
  load(preserve=false){
    const v=this.view;this.original=v.cells.find(c=>c.row===this.row&&c.column===this.column);
    this.readonly=!!this.gridPlan?.error || v.merges_truncated || v.merges.some(m=>this.row>=m.first_row&&this.row<=m.last_row&&this.column>=m.first_column&&this.column<=m.last_column) || (!this.cellHidden.checked&&(v.hidden_rows.includes(this.row)||v.hidden_columns.includes(this.column)));
    this.cellAddress.value=address(this.row,this.column);
    if(!preserve){this.rangePaste.value="";this.rangeAddress.value=address(this.row,this.column);this.cellType.value=this.original?.formula?"formula":this.original?.value?.type||"empty";this.cellValue.value=this.original?.formula??String(this.original?.value?.value??"");this.dirty=false;}
    document.getElementById("cellPreview").disabled=this.readonly;
    this.say(this.readonly?"Merged or hidden cells are read-only in this editor.":"Choose a typed value, then preview. Clear removes formatting and links too.");
  }
  preview(){
    this.invalidate();if(!this.view||this.readonly)return;
    const type=this.cellType.value, text=this.cellValue.value;let command;
    if(type==="clear")command={command:"clear_cell",sheet:this.sheet,row:this.row,column:this.column};
    else {
      let value={type},formula=null;
      if(type==="number"){if(!/^[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$/.test(text.trim())||!Number.isFinite(Number(text)))return this.say("Enter a finite decimal number.");value.value=Number(text);}
      if(type==="text")value.value=text;
      if(type==="bool"){if(!/^(true|false)$/i.test(text.trim()))return this.say("Enter TRUE or FALSE.");value.value=text.trim().toLowerCase()==="true";}
      if(type==="formula"){formula=text.replace(/^=/,"");if(!formula.trim())return this.say("Enter a formula expression.");value={type:"empty"};}
      if(!["number","text","bool","formula","empty"].includes(type))return this.say("Choose a supported value type.");
      command={command:"set_cell",sheet:this.sheet,cell:{...this.original,row:this.row,column:this.column,value,formula}};
    }
    this.reviewCommands([command]);
  }
  previewRange(clear){
    this.invalidate(); if(!this.view)return this.say("Open a workbook before drafting a range.");
    this.dirty=true;
    try {
      const region=clear?clearRegion(this.rangeAddress.value):pasteRegion(this.rangeAddress.value,this.rangePaste.value,this.rangeMode.value);
      const view=this.act("get_cell_region",{sheet:this.sheet,row:region.row,column:region.column,rows:region.rows,columns:region.columns,include_hidden:this.cellHidden.checked});
      if(view.error)throw new Error(view.error);
      if(JSON.stringify(view.revision)!==JSON.stringify(this.view.revision))throw new Error("Workbook changed. Refresh the draft base explicitly before previewing this range.");
      this.reviewCommands(rangeCommands(region,view,this.sheet,this.cellHidden.checked,clear));
    } catch(error){this.say(error.message);}
  }
  reviewCommands(commands){
    const request={base_revision:this.view.revision,idempotency_key:"cell-"+crypto.randomUUID(),commands:[...commands,...(this.cellRecalculate.checked?[{command:"recalculate"}]:[])]};
    const result=this.act("preview_transaction",request);if(result.error)return this.say(result.error);
    const preview=result.preview||result;
    this.cellReview.textContent=preview.diff.map(c=>`${(preview.workbook?.sheets[c.sheet]?.hidden || preview.workbook?.sheets[c.sheet]?.hidden_rows?.includes(c.row) || preview.workbook?.sheets[c.sheet]?.hidden_columns?.includes(c.column)) ? "[Hidden content] " : ""}Sheet ${c.sheet+1}, ${address(c.row,c.column)}\nBefore: ${describe(c.before)}\nAfter: ${describe(c.after)}`).join("\n\n")+"\n"+(preview.receipt.warnings||[]).join("\n");
    const safe = JSON.stringify(preview.receipt,(_,v)=>typeof v==="number"&&Number.isInteger(v)&&!Number.isSafeInteger(v)?"UNSAFE_ID":v).includes("UNSAFE_ID");
    if(!preview.diff.length||safe)return this.say(safe?"Preview identifiers exceed browser editing precision.":"No cell changes proposed.");
    this.pending=request;this.dirty=true;this.cellApply.disabled=false;this.say(`${preview.diff.length} proposed cell change(s). Workbook unchanged.`);
  }
  commit(){if(!this.pending)return;const result=this.act("execute_transaction",this.pending);if(result.error){this.cellApply.disabled=true;return this.say(result.error);}this.dirty=false;this.refresh();this.render();this.say("Applied cell draft.");}
}
