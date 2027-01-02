// SPDX-License-Identifier: MIT OR Apache-2.0
package dev.replen.jetbrains;

import com.intellij.openapi.actionSystem.AnAction;
import com.intellij.openapi.actionSystem.AnActionEvent;
import com.intellij.openapi.actionSystem.CommonDataKeys;
import com.intellij.openapi.editor.Editor;
import com.intellij.openapi.fileEditor.FileDocumentManager;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.ui.Messages;
import com.intellij.openapi.vfs.VfsUtilCore;
import com.intellij.openapi.vfs.VirtualFile;
import dev.replen.ide.IdeSession;
import org.jetbrains.annotations.NotNull;

/** Ask about selected text, added as untrusted file context. */
public final class AskSelectionAction extends AnAction {
    @Override
    public void actionPerformed(@NotNull AnActionEvent event) {
        Project project = event.getProject();
        Editor editor = event.getData(CommonDataKeys.EDITOR);
        if (project == null || editor == null || !editor.getSelectionModel().hasSelection()) {
            Messages.showInfoMessage("Select code before asking Replen.", "Replen");
            return;
        }
        String selected = editor.getSelectionModel().getSelectedText();
        if (selected == null || selected.isBlank()) return;
        String prompt = Messages.showInputDialog(
                project, "Ask about the selected code", "Replen", Messages.getQuestionIcon());
        if (prompt == null || prompt.isBlank()) return;
        VirtualFile file = FileDocumentManager.getInstance().getFile(editor.getDocument());
        String relative = file == null ? "selection" : VfsUtilCore.getRelativePath(file, project.getBaseDir(), '/');
        if (relative == null) relative = file == null ? "selection" : file.getName();
        String language = file == null ? "" : file.getFileType().getName();
        String context = IdeSession.formatFileContext(
                relative,
                language,
                editor.getDocument().getText(),
                selected,
                editor.getSelectionModel().getSelectionStartPosition() == null
                        ? 0
                        : editor.getCaretModel().getCurrentCaret().getLogicalPosition().line + 1,
                editor.getSelectionModel().getSelectionEndPosition() == null
                        ? 0
                        : editor.getCaretModel().getCurrentCaret().getLogicalPosition().line + 1);
        project.getService(ReplenService.class).sendPrompt(prompt, context);
    }
}
