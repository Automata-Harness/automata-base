// SPDX-License-Identifier: MIT OR Apache-2.0
package dev.replen.jetbrains;

import com.intellij.openapi.project.Project;
import dev.replen.ide.IdeSession;
import java.awt.BorderLayout;
import java.util.List;
import java.util.Map;
import javax.swing.JButton;
import javax.swing.JPanel;
import javax.swing.JScrollPane;
import javax.swing.JSplitPane;
import javax.swing.JTextArea;
import javax.swing.JTextField;

/** Swing tool window: transcript, diff facts and host-triggered controls. */
public final class ReplenPanel extends JPanel {
    private final Project project;
    private final JTextArea transcript = new JTextArea();
    private final JTextArea diffs = new JTextArea();
    private final JTextField prompt = new JTextField();

    public ReplenPanel(Project project) {
        super(new BorderLayout());
        this.project = project;
        transcript.setEditable(false);
        transcript.setLineWrap(true);
        diffs.setEditable(false);
        ReplenService service = project.getService(ReplenService.class);
        service.setListener(this::refresh);
        JButton send = new JButton("Send");
        JButton cancel = new JButton("Cancel");
        JButton trust = new JButton("Trust");
        send.addActionListener(event -> {
            String text = prompt.getText().trim();
            if (!text.isEmpty()) {
                prompt.setText("");
                service.sendPrompt(text, "");
            }
        });
        cancel.addActionListener(event -> service.cancel());
        trust.addActionListener(event -> service.reviewTrust());
        JPanel controls = new JPanel(new BorderLayout());
        JPanel buttons = new JPanel();
        buttons.add(send);
        buttons.add(cancel);
        buttons.add(trust);
        controls.add(prompt, BorderLayout.CENTER);
        controls.add(buttons, BorderLayout.EAST);
        JSplitPane split = new JSplitPane(JSplitPane.VERTICAL_SPLIT, new JScrollPane(transcript), new JScrollPane(diffs));
        add(split, BorderLayout.CENTER);
        add(controls, BorderLayout.SOUTH);
        refresh();
    }

    private void refresh() {
        ReplenService service = project.getService(ReplenService.class);
        try {
            IdeSession session = service.session();
            StringBuilder text = new StringBuilder();
            @SuppressWarnings("unchecked")
            List<Map<String, Object>> items = (List<Map<String, Object>>) session.items();
            for (Map<String, Object> item : items) {
                text.append(item.get("kind")).append(": ");
                if (item.containsKey("text")) text.append(item.get("text"));
                else if (item.containsKey("summary")) text.append(item.get("summary"));
                else if (item.containsKey("path")) text.append(item.get("path"));
                text.append("\n\n");
            }
            StringBuilder diffText = new StringBuilder();
            @SuppressWarnings("unchecked")
            List<Map<String, Object>> facts = (List<Map<String, Object>>) session.diffs();
            for (Map<String, Object> diff : facts) diffText.append(IdeSession.renderDiff(diff)).append("\n");
            javax.swing.SwingUtilities.invokeLater(() -> {
                transcript.setText(text.toString());
                diffs.setText(diffText.toString());
            });
        } catch (Exception error) {
            javax.swing.SwingUtilities.invokeLater(() -> transcript.setText("Replen: " + error.getMessage()));
        }
    }
}
