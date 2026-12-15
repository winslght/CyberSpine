# CyberSpine Git 开发规范

本规范适用于所有参与者，包括 Muse 调度的 Agent、Windows 本机 Agent 和服务器上的开发会话。接到任务时先读根目录的 [AGENTS.md](../AGENTS.md)。推送、发布和删除远端分支沿用项目已有的授权要求。

## 分支职责

| 分支 | 用途 |
| --- | --- |
| `develop` | 默认分支和日常开发主线。从本规范生效起，新提交保持线性。 |
| `archive/python-dev` | Python 旧版历史归档，供查阅和恢复。 |
| `feat/<task>`、`fix/<task>`、`docs/<task>` | 短期任务分支。名称说明任务，多个 Agent 并行时使用不同分支和工作树。 |

## 开始任务

1. 用 `git status -sb`、`git worktree list` 检查当前目录、分支和未提交改动。保留其他人的改动。
2. 用 `git fetch origin` 更新远端引用。从最新的 `origin/develop` 开任务分支。并行任务分别使用独立工作树；已有依赖任务时，向集成方注明先后关系。
3. 一个分支只做一项可独立验收的工作。提交前检查暂存区，避免带入无关改动、运行日志、凭据或构建产物。提交标题写清实际变化，交接记录写明验证方法、结果和待测项。

单任务可以在干净的当前工作树里用 `git switch -c feat/<task> origin/develop` 开分支。并行任务从仓库目录创建独立工作树。下面用「摘要导出」任务举例。

```powershell
git fetch origin
git worktree add -b feat/summary-export ../worktrees/summary-export origin/develop
```

## 同步与合入

- **主线同步只做快进。** 在干净的 `develop` 上用 `git pull --ff-only`。遇到分叉，先用 `git log --left-right --oneline origin/develop...develop` 确认两边各自的提交。需要保留的本地变更先留在任务分支，由集成方基于最新主线处理。
- **同一时间只有一个集成方更新远端 `develop`。** 多个 Agent 可以各自开发和提交，交接时提供分支名、提交 SHA、改动范围、验证结果和依赖关系。集成方每合入一项，就重新获取主线，检查下一项与上一项是否冲突。
- **默认用 Squash Merge。** 一个经过验证的任务在主线产生一笔提交。确实需要保留多笔独立、可分别审查或回滚的提交时，可以使用 Rebase and Merge。同步和合入时禁止向 `develop` 新增双亲合并提交。
- **小改动可以直接快进。** 已获授权的集成方可以从最新主线提交单项小改动并正常推送。远端在此期间推进时，重新获取远端，基于最新主线重放自己的未发布提交，复验后再推。
- **保护共享历史。** 禁止对 `develop` 和归档分支强推、重置远端或重写已发布提交。自己独占的任务分支可以 rebase；分支已交给其他 Agent 使用时，先协调，再改变其提交历史。

本地 Squash 合入时，从干净、已同步的 `develop` 开始，顺序为 `git merge --squash <任务分支>`、检查暂存差异、运行与该任务对应的验证、`git commit`。遇到冲突，在自己的工作树里解决并重新验证，再提交。推送前重新获取远端，并确认 `origin/develop` 仍是 `HEAD` 的祖先。下面第二条命令应成功，第三条应没有输出。

```powershell
git fetch origin
git merge-base --is-ancestor origin/develop HEAD
git log --merges --oneline origin/develop..HEAD
```

## 合入后清理

推送后核对远端 `develop` 的提交 SHA。清理前确认对应 PR 已合入，或确认变更已由主线上的 Squash 提交承接，并核对任务工作树没有未提交内容。Squash 会生成新的提交 SHA，原分支的 SHA 可能查不到祖先关系，此时以 PR 的合入记录和实际差异为准。确认没有独有工作后，按既有授权删除任务分支并移除工作树。

查看旧历史的主线顺序时使用 `git log --first-parent --oneline develop -30`。
