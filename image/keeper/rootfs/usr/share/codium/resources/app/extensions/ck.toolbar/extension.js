// Two buttons for the contestant: Run (the same task as Ctrl+F5) and Debug (the same as F5), so nobody needs a key.
// The file is saved first, because both build from the file on disk.
const vscode = require("vscode");

async function saved(then) {
  await vscode.commands.executeCommand("workbench.action.files.save");
  return then();
}

function activate(context) {
  context.subscriptions.push(
    vscode.commands.registerCommand("ck.run", () =>
      saved(() => vscode.commands.executeCommand("workbench.action.tasks.runTask", "Run current file"))),
    vscode.commands.registerCommand("ck.debug", () =>
      saved(() => vscode.commands.executeCommand("workbench.action.debug.start"))),
  );
}

module.exports = { activate };
