// SPDX-License-Identifier: MIT OR Apache-2.0
package dev.replen.jetbrains;

import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.components.Service;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.ui.Messages;
import com.intellij.ide.util.PropertiesComponent;
import dev.replen.ide.IdeSession;
import dev.replen.ide.RpcClient;
import dev.replen.ide.SocketDiscovery;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** Project service owning the daemon connection and host-rendered approvals. */
@Service(Service.Level.PROJECT)
public final class ReplenService {
    private final Project project;
    private RpcClient client;
    private IdeSession session;
    private Runnable listener = () -> {};

    public ReplenService(Project project) {
        this.project = project;
    }

    public void setListener(Runnable listener) {
        this.listener = listener == null ? () -> {} : listener;
    }

    private String workspacePath() {
        String base = project.getBasePath();
        return base == null ? "." : base;
    }

    public synchronized IdeSession session() throws Exception {
        if (session != null) return session;
        String override = PropertiesComponent.getInstance(project).getValue("replen.socketPath", "");
        SocketDiscovery.Result discovered = SocketDiscovery.discover(
                Path.of(workspacePath()), System.getenv(), override);
        String socketPath = SocketDiscovery.validateSocketPath(discovered.socketPath());
        client = new RpcClient(socketPath);
        IdeSession created = new IdeSession(client);
        created.onChange(() -> ApplicationManager.getApplication().invokeLater(listener));
        created.onPermissionAsked(pending -> ApplicationManager.getApplication()
                .invokeLater(() -> askPermission(created, pending)));
        created.onAskAsked(pending -> ApplicationManager.getApplication()
                .invokeLater(() -> askQuestion(created, pending)));
        created.initialize("replen-jetbrains", "0.1.0");
        String resume = PropertiesComponent.getInstance(project).getValue("replen.session", "");
        created.attach(resume);
        session = created;
        listener.run();
        return session;
    }

    private void askPermission(IdeSession created, Map<String, Object> pending) {
        String action = String.valueOf(pending.get("action"));
        String resource = String.valueOf(pending.get("resource"));
        String ask = String.valueOf(pending.get("ask"));
        String detail = "Action: " + action + "\nResource: " + resource
                + "\nThis host dialog is never auto-approved from project files.";
        int choice = Messages.showDialog(
                project,
                detail,
                "Replen Permission Request",
                new String[] {"Allow once", "Allow session", "Deny"},
                2,
                Messages.getWarningIcon());
        try {
            if (choice == 0) created.answerPermission(ask, "once");
            else if (choice == 1) created.answerPermission(ask, "session");
            else if (choice == 2) created.answerPermission(ask, "deny");
            // A closed dialog leaves the ask unanswered so the daemon times out.
        } catch (RuntimeException error) {
            Messages.showErrorDialog(project, error.getMessage(), "Replen");
        }
    }

    private void askQuestion(IdeSession created, Map<String, Object> pending) {
        String question = String.valueOf(pending.get("question"));
        String prompt = String.valueOf(pending.get("prompt"));
        Object rawOptions = pending.get("options");
        try {
            if (rawOptions instanceof List<?> list && !list.isEmpty()) {
                List<String> choices = new ArrayList<>();
                for (Object item : list) choices.add(String.valueOf(item));
                choices.add("Decline");
                int picked = Messages.showChooseDialog(
                        project,
                        prompt,
                        "Replen Question",
                        Messages.getQuestionIcon(),
                        choices.toArray(new String[0]),
                        choices.get(0));
                if (picked < 0) return;
                Map<String, Object> answer = new LinkedHashMap<>();
                if (picked >= list.size()) answer.put("decline", true);
                else answer.put("index", (long) picked);
                created.answerAsk(question, answer);
            } else {
                String text = Messages.showInputDialog(project, prompt, "Replen Question", Messages.getQuestionIcon());
                if (text == null) return;
                Map<String, Object> answer = new LinkedHashMap<>();
                answer.put("text", text);
                created.answerAsk(question, answer);
            }
        } catch (RuntimeException error) {
            Messages.showErrorDialog(project, error.getMessage(), "Replen");
        }
    }

    public void sendPrompt(String text, String fileContext) {
        ApplicationManager.getApplication().executeOnPooledThread(() -> {
            try {
                session().sendPrompt(text, fileContext);
            } catch (Exception error) {
                ApplicationManager.getApplication().invokeLater(
                        () -> Messages.showErrorDialog(project, error.getMessage(), "Replen"));
            }
        });
    }

    public void cancel() {
        ApplicationManager.getApplication().executeOnPooledThread(() -> {
            try {
                if (session != null) session.cancel();
            } catch (Exception error) {
                ApplicationManager.getApplication().invokeLater(
                        () -> Messages.showErrorDialog(project, error.getMessage(), "Replen"));
            }
        });
    }

    public void reviewTrust() {
        ApplicationManager.getApplication().executeOnPooledThread(() -> {
            try {
                Map<String, Object> view = session().requestTrust();
                @SuppressWarnings("unchecked")
                List<Map<String, Object>> delta =
                        (List<Map<String, Object>>) view.getOrDefault("delta", List.of());
                if (delta.isEmpty()) {
                    ApplicationManager.getApplication().invokeLater(
                            () -> Messages.showInfoMessage(project, "No workspace artifacts need trust review.", "Replen"));
                    return;
                }
                ApplicationManager.getApplication().invokeLater(() -> {
                    List<Map<String, Object>> answers = new ArrayList<>();
                    for (Map<String, Object> item : delta) {
                        String message = String.valueOf(item.get("artifact")) + " ("
                                + item.get("path") + "): " + item.get("risk");
                        int choice = Messages.showYesNoDialog(
                                project,
                                message,
                                "Replen Workspace Trust",
                                "Accept this artifact",
                                "Decline",
                                Messages.getWarningIcon());
                        Map<String, Object> answer = new LinkedHashMap<>();
                        answer.put("artifact", String.valueOf(item.get("artifact")));
                        answer.put("accept", choice == Messages.YES);
                        answer.put("hash", String.valueOf(item.get("hash")));
                        answers.add(answer);
                    }
                    ApplicationManager.getApplication().executeOnPooledThread(() -> {
                        try {
                            session().answerTrust(answers);
                        } catch (Exception error) {
                            ApplicationManager.getApplication().invokeLater(
                                    () -> Messages.showErrorDialog(project, error.getMessage(), "Replen"));
                        }
                    });
                });
            } catch (Exception error) {
                ApplicationManager.getApplication().invokeLater(
                        () -> Messages.showErrorDialog(project, error.getMessage(), "Replen"));
            }
        });
    }

    public String statusText() {
        if (session == null) return "Replen: disconnected";
        return "Replen: " + session.sessionId() + " (" + session.status() + ")";
    }
}
