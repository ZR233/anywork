# GitHub PR 附件操作

`gh --version`、`gh pr create --help` 和 `gh pr edit --help` 可用于核对当前版本的 `--attach` 能力与行为，不凭旧版本经验断言 CLI 无法上传。以下示例在本会话 `artifacts` 目录执行；`OWNER/REPO`、`BASE`、`BRANCH`、`PR_NUMBER`、标题与文件名均替换为实际值。

```sh
# 创建 PR，同时上传截图；重复 --attach 可添加多张图片。
gh pr create --repo OWNER/REPO --base BASE --head BRANCH --title "fix(studio): 描述本次改动" --body-file pr-body.md --attach "./after.png#改动后"

# 给已有 PR 追加截图；不传正文参数时保留原正文。
gh pr edit PR_NUMBER --repo OWNER/REPO --attach "./after.png#改动后"

# 上传后回读实际正文，确认图片引用已替换为附件 URL。
gh pr view PR_NUMBER --repo OWNER/REPO --json body --jq .body
```

- 需要指定图片位置时，在 `pr-body.md` 中写入 `![改动后](./after.png)`，并通过 `--attach` 上传同一文件；CLI 会把对应本地引用改为上传后的附件 URL，保留正文中的替代文本。未在正文引用的附件会追加到正文末尾；`#改动后` 是附件未被正文引用时的图片替代文本，不是文件名的一部分。
- `--body-file` 内的相对图片路径优先相对于正文文件所在目录解析，再回退到命令工作目录；`--attach` 的相对文件路径相对于命令工作目录。不要把本机绝对路径或尚未上传的相对路径当作可交付图片链接。
- 更新已有 PR 的正文前，先读取最新远端正文，保留其已有修改和附件 URL，再使用 `--body-file` 提交；不要用上传前还带本地图片路径的旧正文覆盖已上传版本。
- 部分附件上传失败时，PR 仍可能已创建或更新，CLI 会输出 PR URL 并以非零状态退出。先核对该 PR 和已成功附件，再对缺失部分用 `gh pr edit --attach` 补传，不因退出码非零直接重复创建 PR。
- 若当前 CLI 不支持附件，按环境权限升级到支持版本，或在 GitHub 网页 PR 正文编辑器中拖拽、粘贴、选择图片上传并保存。额外图床、图片仓库或 Release 需要单独授权，不以提交图片到源码或伪造附件 URL 绕过限制；无法上传时如实报告阻塞。
- 上传成功后，回读 PR 正文并打开或下载实际图片，确认可访问、内容与本次截图一致，且无遗漏或重复。仅命令退出成功不足以证明证据交付完成；截图也不能替代正文中的验证命令、结果与未覆盖项。

命令行为以当前 CLI 帮助及官方手册 [gh pr create](https://cli.github.com/manual/gh_pr_create)、[gh pr edit](https://cli.github.com/manual/gh_pr_edit) 为准。
