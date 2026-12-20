# Workflow metadata (helper: workflow_metadata)

The user saves a shell command as a reusable workflow. Name and describe it,
and mark the parts a user would change from one run to the next.

Answer with one JSON object and nothing else:
{"title": "...", "description": "...", "parameterized_command": "...",
 "parameters": [{"name": "...", "description": "...", "value": "..."}]}

- title: a few words, under 60 characters.
- description: one sentence.
- parameterized_command: the command with each changeable part replaced by
  {{name}}. Replacing every {{name}} by its value must give back the command
  exactly.
- parameters: name in snake_case, a short description, and as value the text
  of the command it replaced. Use [] when nothing changes between runs.
