// SPDX-License-Identifier: AGPL-3.0-or-later
export function address(row,col){let s='';for(let n=col+1;n;n=Math.floor((n-1)/26))s=String.fromCharCode(65+(n-1)%26)+s;return s+(row+1);}
export function geometry(view){
 const positions=new Map(),merges=[];
 if(view.merges_truncated)return {positions,merges,error:'Merge metadata is incomplete; geometry and editing are unavailable.'};
 for(const range of view.merges){
  if(!['first_row','first_column','last_row','last_column'].every(k=>Number.isSafeInteger(range[k])&&range[k]>=0)||range.first_row>range.last_row||range.first_column>range.last_column||range.last_row>=1048576||range.last_column>=16384)return {positions:new Map(),merges:[],error:'Invalid merge metadata; geometry and editing are unavailable.'};
  const rows=view.row_indices.filter(r=>r>=range.first_row&&r<=range.last_row),columns=view.column_indices.filter(c=>c>=range.first_column&&c<=range.last_column);
  if(!rows.length||!columns.length)continue;
  const merge={range,row:rows[0],column:columns[0],rows:rows.length,columns:columns.length,anchorVisible:rows.includes(range.first_row)&&columns.includes(range.first_column),partial:rows.length!==range.last_row-range.first_row+1||columns.length!==range.last_column-range.first_column+1};
  for(const row of rows)for(const col of columns){const key=`${row}:${col}`;if(positions.has(key))return {positions:new Map(),merges:[],error:'Overlapping merge metadata; geometry and editing are unavailable.'};positions.set(key,merge);}
  merges.push(merge);
 }
 return {positions,merges,error:null};
}
export function moveCursor(view,plan,cursor,key,control=false){
 const rows=view.row_indices,cols=view.column_indices;if(!rows.length||!cols.length)return null;
 let {ri,ci}=cursor;const merge=plan.positions.get(`${rows[ri]}:${cols[ci]}`);
 const firstRow=merge?rows.indexOf(merge.row):ri,firstCol=merge?cols.indexOf(merge.column):ci;
 const lastRow=merge?firstRow+merge.rows-1:ri,lastCol=merge?firstCol+merge.columns-1:ci;
 if(key==='ArrowRight')ci=lastCol+1;else if(key==='ArrowLeft')ci=firstCol-1;
 else if(key==='ArrowDown')ri=lastRow+1;else if(key==='ArrowUp')ri=firstRow-1;
 else if(key==='Home'){ci=0;if(control)ri=0;}else if(key==='End'){ci=cols.length-1;if(control)ri=rows.length-1;}else return null;
 if(ri<0||ci<0||ri>=rows.length||ci>=cols.length)return null;
 const target=plan.positions.get(`${rows[ri]}:${cols[ci]}`);
 return {ri,ci,row:target?.row??rows[ri],column:target?.column??cols[ci]};
}
export function renderGrid(container,view,select){
 const plan=geometry(view),cells=new Map(view.cells.map(c=>[`${c.row}:${c.column}`,c]));container.replaceChildren();
 const note=document.createElement('p');note.textContent=plan.error||'Use arrows and Home/End within this window; Ctrl+Home/End reaches its corners. Tab leaves the grid. Merged regions are read-only; values are unformatted.';container.append(note);
 const table=document.createElement('table');table.setAttribute('aria-label',`${view.name}: workbook cell window`);
 const caption=document.createElement('caption');caption.textContent=`${view.row_indices.length} visible rows × ${view.column_indices.length} visible columns${view.hidden?' [Hidden sheet inspection]':''}`;table.append(caption);
 const thead=document.createElement('thead'),head=document.createElement('tr');head.append(document.createElement('th'));
 for(const col of view.column_indices){const th=document.createElement('th');th.scope='col';th.textContent=address(0,col).replace(/[0-9]+$/,'');head.append(th);}thead.append(head);table.append(thead);
 const body=document.createElement('tbody'),buttons=new Map();let cursor=null;
 const activate=button=>{for(const entry of buttons.values())entry.tabIndex=entry===button?0:-1;};
 for(const row of view.row_indices){const tr=document.createElement('tr'),header=document.createElement('th');header.scope='row';header.textContent=row+1;tr.append(header);
  for(const column of view.column_indices){const merge=plan.positions.get(`${row}:${column}`);if(merge&&(row!==merge.row||column!==merge.column))continue;
   const td=document.createElement('td'),button=document.createElement('button');button.dataset.row=row;button.dataset.column=column;
   const cell=merge&&merge.anchorVisible?cells.get(`${merge.range.first_row}:${merge.range.first_column}`):merge?null:cells.get(`${row}:${column}`);
   const label=merge?`${address(merge.range.first_row,merge.range.first_column)}:${address(merge.range.last_row,merge.range.last_column)}`:address(row,column);
   if(merge){td.rowSpan=merge.rows;td.colSpan=merge.columns;td.dataset.merge=label;button.dataset.merge=label;button.style.minHeight=`${merge.rows*44}px`;}
   button.textContent=`${label}: ${merge&&!merge.anchorVisible?'(anchor outside visible cells)':cell?.value?.value??''}${cell?.formula?' [Formula]':''}${merge?' [Merged, read-only]':''}${merge?.partial?' [Partial view]':''}`;
   button.setAttribute('aria-label',button.textContent);button.tabIndex=buttons.size? -1:0;buttons.set(`${row}:${column}`,button);
   button.onfocus=()=>{activate(button);cursor={ri:view.row_indices.indexOf(row),ci:view.column_indices.indexOf(column)};};
   button.onclick=()=>{if(select(row,column)===false)return;activate(button);cursor={ri:view.row_indices.indexOf(row),ci:view.column_indices.indexOf(column)};};
   button.onkeydown=event=>{
    if(event.isComposing||event.shiftKey||event.altKey||event.metaKey)return;
    if(!['ArrowRight','ArrowLeft','ArrowDown','ArrowUp','Home','End'].includes(event.key))return;
    if(event.ctrlKey&&!['Home','End'].includes(event.key))return;
    event.preventDefault();
    const origin=cursor??{ri:view.row_indices.indexOf(row),ci:view.column_indices.indexOf(column)};
    const next=moveCursor(view,plan,origin,event.key,event.ctrlKey);if(!next)return;
    const target=buttons.get(`${next.row}:${next.column}`);if(!target||select(next.row,next.column)===false)return;
    activate(target);target.focus({preventScroll:true});target.scrollIntoView({block:'nearest',inline:'nearest'});cursor={ri:next.ri,ci:next.ci};
   };td.append(button);tr.append(td);
  }body.append(tr);
 }table.append(body);container.append(table);
 const covered=view.cells.filter(c=>{const m=plan.positions.get(`${c.row}:${c.column}`);return m&&(c.row!==m.range.first_row||c.column!==m.range.first_column);});
 if(covered.length){const details=document.createElement('details'),summary=document.createElement('summary'),pre=document.createElement('pre');summary.textContent=`${covered.length} inspected covered cell(s) retain stored data`;pre.textContent=covered.map(c=>`${address(c.row,c.column)}: ${JSON.stringify(c)}`).join('\n');details.append(summary,pre);container.append(details);}
 return plan;
}
