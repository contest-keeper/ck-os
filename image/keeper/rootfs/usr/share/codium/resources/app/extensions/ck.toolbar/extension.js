// Two buttons for the contestant: Run (the same task as Ctrl+F5) and Debug (the same as F5), so nobody needs a key.
// Both build from the file on disk, so the file is saved first, and nothing starts if the save did not happen.
const vscode = require("vscode");

async function saveThen(command, ...args) {
  const editor = vscode.window.activeTextEditor;
  if (editor && editor.document.isDirty) {
    await editor.document.save();
    if (editor.document.isDirty) {
      vscode.window.showErrorMessage("The file could not be saved, so nothing was started.");
      return undefined;
    }
    // Both commands build the file of the active editor: after a switch during the save that is another file.
    if (vscode.window.activeTextEditor?.document !== editor.document) {
      vscode.window.showErrorMessage("Another file was opened while saving, so nothing was started.");
      return undefined;
    }
  }
  return vscode.commands.executeCommand(command, ...args);
}

function activate(context) {
  context.subscriptions.push(
    vscode.commands.registerCommand("ck.run", () => saveThen("workbench.action.tasks.runTask", "Run current file")),
    vscode.commands.registerCommand("ck.debug", () => saveThen("workbench.action.debug.start")),
  );
}

module.exports = { activate };
