// SPDX-License-Identifier: AGPL-3.0-or-later

use irondocuments::{
    adf::oplog::Actor,
    command::EditAuthority,
    editing::{self, Editor, USER_ACTOR},
};
use serde_json::{Value, json};

pub fn apply(editor: &mut Editor, commands: Value) -> Value {
    let request = json!({"base_revision": editor.revision(), "commands": commands});
    let transaction = editing::request(&request, USER_ACTOR, 1).unwrap();
    let actor = Actor {
        id: USER_ACTOR,
        name: "user".into(),
        is_agent: false,
    };
    let authority = EditAuthority {
        actor: USER_ACTOR,
        can_edit: true,
    };
    serde_json::to_value(editor.execute(actor, authority, transaction).unwrap()).unwrap()
}

pub fn populated_notebook() -> (Editor, Vec<u8>) {
    let blank = irondocuments::notebook::Notebook::new_file("Field notes").unwrap();
    let mut editor = Editor::open(&blank, Some("notes.adf")).unwrap();
    apply(
        &mut editor,
        json!([
            {"command":"edit_notebook","edit":"add_section","title":"Field work"},
            {"command":"edit_notebook","edit":"add_page","section":2,"title":"First survey"},
            {"command":"edit_notebook","edit":"add_page","section":2,"title":"Second survey"},
            {"command":"insert_block","section":4,"block":{"block":"paragraph","content":[
                {"inline":"run","text":"Return to the basalt outcrop."}
            ]}},
            {"command":"insert_block","section":3,"block": irondocuments::notebook::task_block("Label samples", false)},
        {"command":"edit_notebook","edit":"toggle_tag","id":4,"tag":"Field observations"}
        ]),
    );
    let bytes = editor.save("notes.adf").unwrap();
    (editor, bytes)
}

pub fn expected(editor: &Editor) -> (Value, Value) {
    (
        json!({"revision":editor.revision(),"notebook":editor.notebook()}),
        json!({"revision":editor.revision(),"hits":editor.search_notebook("basalt").unwrap()}),
    )
}
