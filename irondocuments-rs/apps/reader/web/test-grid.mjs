// SPDX-License-Identifier: AGPL-3.0-or-later
import assert from 'node:assert/strict';import {geometry,moveCursor} from './grid.js';
const range={first_row:0,first_column:0,last_row:2,last_column:2};const base={row_indices:[0,1,2,3],column_indices:[0,1,2,3],merges:[range]};
let g=geometry(base);assert.equal(g.positions.size,9);assert.equal(g.merges[0].rows,3);assert.equal(g.merges[0].partial,false);
g=geometry({...base,row_indices:[1,2,3],column_indices:[1,2,3]});assert.equal(g.merges[0].anchorVisible,false);assert.equal(g.merges[0].row,1);assert.equal(g.merges[0].partial,true);
g=geometry({...base,row_indices:[0,2,3]});assert.equal(g.merges[0].rows,2);assert.equal(g.merges[0].anchorVisible,true);assert.equal(g.merges[0].partial,true);
for(const patch of [{merges_truncated:true},{merges:[range,range]},{merges:[{...range,last_row:-1}]}]){g=geometry({...base,...patch});assert.ok(g.error);assert.equal(g.positions.size,0);}
console.log('Grid merge geometry, clipping, hidden gaps and conservative metadata checks passed');

const view={row_indices:[0,2,5],column_indices:[0,2,4],merges:[{first_row:0,first_column:0,last_row:2,last_column:2}]};const plan=geometry(view);
assert.deepEqual(moveCursor(view,plan,{ri:0,ci:0},'ArrowRight'),{ri:0,ci:2,row:0,column:4});
assert.deepEqual(moveCursor(view,plan,{ri:1,ci:2},'ArrowLeft'),{ri:1,ci:1,row:0,column:0});
assert.deepEqual(moveCursor(view,plan,{ri:1,ci:1},'ArrowRight'),{ri:1,ci:2,row:2,column:4});
assert.deepEqual(moveCursor(view,plan,{ri:0,ci:0},'ArrowDown'),{ri:2,ci:0,row:5,column:0});
assert.equal(moveCursor(view,plan,{ri:0,ci:0},'ArrowLeft'),null);
assert.deepEqual(moveCursor(view,plan,{ri:2,ci:2},'Home',true),{ri:0,ci:0,row:0,column:0});
assert.deepEqual(moveCursor(view,plan,{ri:0,ci:0},'End',true),{ri:2,ci:2,row:5,column:4});
console.log('Keyboard cursor bounds, merge transitions and hidden index navigation passed');
