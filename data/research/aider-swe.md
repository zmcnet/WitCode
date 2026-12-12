# Aider / SWE-agent 架构调研：编辑格式契约、ACI 与强弱模型

- 调研日期：2026-12-06
- 方式：GitHub 浅克隆到全新空目录，只读源码，未执行任何仓库代码
- Aider：`C:\Data\work\agent\WitCode\tmp\aider\`，commit `5dc9490bb35f9729ef2c95d00a19ccd30c26339c`（2026-05-22）
- SWE-agent：`C:\Data\work\agent\WitCode\tmp\swe-agent\`，commit `3ea751c087f32b16e039a2233dd6eefecef325d5`（2026-07-16）
- 用途：为 WitCode Engine Profile 的 tool_declarations / loop_policy 提供契约化参考；下文行号以克隆快照为准
- 预先说明：Aider 的 "edit format" 不是装饰性开关，而是 **system prompt + few-shot + 解析器 + 应用器 + 失败分类 + 每模型默认值** 打包在一起的类；SWE-agent 的 tool bundle 是 **YAML 声明 + 容器内可执行文件 + state 命令 + 解析器 + 过滤器** 的包。两者都证明工具声明必须是"一整套 ACI"，而不是名字加 JSON Schema。

---

## 0. 总体判断

| 维度 | Aider | SWE-agent |
|---|---|---|
| 编辑通道 | 带内（in-band）：模型在正文里输出 SEARCH/REPLACE 或 diff 文本，宿主事后解析 | 带外（out-of-band）：模型输出命令名+参数，宿主把命令行交给 shell/工具执行 |
| 谁定义工具 | Python 类（`edit_format` 常量 + `gpt_prompts` 类 + `get_edits`/`apply_edits`） | YAML `config.yaml`（signature/docstring/arguments）+ `bin/` 可执行脚本 |
| 失败回灌 | 反射消息（`reflected_message`），以 user 角色重发，上限 3 次 | 格式化错误模板 requery，上限 `max_requeries=3`，超限自动提交退出 |
| 终止 | 无显式终止命令；本轮无编辑即停，靠用户新消息续跑 | 显式 `submit` / `exit` / `exit_forfeit` 命令 + 一组错误退出码 |
| 强弱模型 | main / weak / editor 三层静态绑定；weak 只做摘要与 commit message，editor 只在 architect 模式用 | 单模型运行；`RetryAgent` 可多 attempt + 评审模型，或 `model.fallbacks` 交给 litellm |
| 规模假设 | 单仓库、单 agent、交互式 CLI | 单容器、单 agent、批量 benchmark |

对 WitCode 最有用的是两者的 **失败分类学** 与 **声明完整性**；最需要警惕的是它们都把"工具语义"和"执行环境"焊死（Aider 焊在 Python 类，SWE-agent 焊在容器 shell），而 WitCode 要求工具走宿主审批/沙箱流水线且 Profile 可整体替换。

---

## 1. Aider

### 1.1 架构轮廓

- `aider/coders/base_coder.py:88` 的 `Coder` 是基类；`Coder.create()`（同文件 125-201）按 `edit_format` 字符串在 `coders.__all__` 里反射查找类并实例化，找不到抛 `UnknownEditFormat`（57-62），合法值列表由类常量动态汇总（`aider/args.py:45-53`）。
- 每个格式 = 一个 Coder 子类，类上有 `edit_format: str` 和 `gpt_prompts` 类；prompt 的每个槽位（`main_system`、`example_messages`、`files_content_prefix`、`repo_content_prefix`、`system_reminder`、`shell_cmd_prompt`）都是可被格式覆盖的类属性（`aider/coders/base_prompts.py`）。
- 提示组装顺序固定在 `ChatChunks.all_messages()`（`aider/coders/chat_chunks.py:19-28`）：system → examples → readonly_files → repo → done → chat_files → cur → reminder。切换格式时旧 assistant 消息会被摘要，否则新模型会模仿旧格式（`base_coder.py:154-170`）；摘要失败则保留全量历史并告警。
- 格式切换入口：`--edit-format/--chat-mode`、`/chat-mode`、`/code`、`/architect`、`/ask` 等（`aider/commands.py:138-200`）。`--apply` 可把外部文本按当前格式离线 apply（`aider/main.py:1082-1096`）。

### 1.2 edit format 枚举与各自契约

注册表 `aider/coders/__init__.py:19-37` 导出 14 个 Coder 类，其中 13 个带 `edit_format`、可被 `Coder.create()` 按名实例化（`func` 有格式名但被注释掉，两个函数调用 coder 连 `edit_format` 都没有）。按语义分四族：

**A. 无编辑族（只读/元模式）**

| 格式 | 类 | 契约 |
|---|---|---|
| `ask` | `ask_coder.py` | `AskPrompts.main_system` 只要求回答；`overeager_prompt` 覆盖为"不要给完整 diff，给计划即可"。不调用 apply |
| `help` | `help_coder.py` | 产品帮助问答，不带仓库上下文 |
| `context` | `context_coder.py` | 让模型只输出"该改哪些文件"；`reply_completed` 把提到的文件加入 chat，并强制 `repo_map.refresh="always"`、map tokens 乘 `map_mul_no_files`（`context_coder.py:11-22`） |
| `architect` | `architect_coder.py` | 继承 `AskCoder`，本身不写文件；`reply_completed` 把方案交给 editor 子 coder（见 1.6） |

**B. 搜索/替换族**

| 格式 | 类 | 契约要点 |
|---|---|---|
| `diff` | `editblock_coder.py:15` | 文件路径单独一行 + 围栏 + `<<<<<<< SEARCH` / `=======` / `>>>>>>> REPLACE` 块。`find_original_update_blocks` 解析；缺文件名抛 `missing_filename_err`（399-402）；路径不匹配时依次尝试 chat 内其它文件（47-62） |
| `diff-fenced` | `editblock_fenced_coder.py` | 同一解析器，但 few-shot 把"文件名 + 块"整个放进围栏（`editblock_fenced_prompts.py`），降低路径行被吃掉的概率 |
| `patch` | `patch_coder.py:210` | OpenAI V4A 风格 `*** Begin Patch` / `*** Update File:` / `@@`，自带 `ActionType` 枚举与 `DiffError`；解析结果 `actions` 以 path 为键，每文件只能一个块（重复块后者覆盖前块，352/393） |

**C. 整文件族**

| 格式 | 类 | 契约要点 |
|---|---|---|
| `whole` | `wholefile_coder.py:10` | 文件名一行 + 围栏 + **完整文件内容**；`system_reminder` 明令禁止 `...` 省略（`wholefile_prompts.py:42-66`）。缺文件名时若有唯一 chat 文件则推断，否则抛错（82-90） |
| `editor-whole` | `editor_whole_coder.py` | `whole` 的 editor 变体，prompt 去掉 shell 建议与寒暄 |
| `func`（未注册） | `single_wholefile_func_coder.py`，另有 `wholefile_func_coder.py`、`editblock_func_coder.py` | JSON function calling：`write_file{explanation, content}` 或 `write_file{explanation, files[{path,content}]}` / `replace_lines{explanation, edits[]}`。后两者无 `edit_format` 且 `__init__` 直接 `raise RuntimeError("Deprecated...")`（`wholefile_func_coder.py:53`）；`func` 有格式名但 `coders/__init__.py:18` 把导入注释掉了 |

**D. unified diff 族**

| 格式 | 类 | 契约要点 |
|---|---|---|
| `udiff` | `udiff_coder.py:46` | `--- a` / `+++ b` / `@@` hunk；`@@` 后可省略行号，靠内容定位；只接受能唯一定位的 hunk |
| `udiff-simple` | `udiff_simple.py` | 同一应用器，prompt 不写 `@@ ... @@` 规则、few-shot 为空，让模型自由输出 diff（`udiff_simple_prompts.py`） |
| `editor-diff` / `editor-diff-fenced` | `editor_editblock_coder.py`、`editor_diff_fenced_coder.py` | 供 architect 的 editor 使用；prompt 砍掉 shell 段，只留"ONLY EVER RETURN CODE IN A SEARCH/REPLACE BLOCK"（`editor_editblock_prompts.py`） |

**每模型默认格式**：`ModelSettings.edit_format` 默认 `"whole"`（`models.py:131`），逐模型覆盖为 `diff`/`udiff` 等（`models.py:439-573`）。`get_editor_model` 在未指定时取 editor 模型自身的格式，并把 `diff/whole/diff-fenced` 自动改写成 `editor-*`（`models.py:640-644`）。`--copy-paste` 同样把主格式改写成 `editor-*`（`main.py:871-874`）。这说明 Aider 认为 "哪个模型 → 哪种格式" 是模型能力问题，不是用户偏好。

**格式契约的共性约束**（由 `base_coder.py` 强制）：

- `get_edits()` 只读 `partial_response_content`，失败必须 `raise ValueError`，`apply_edits()` 只做纯文本替换；
- `apply_edits_dry_run()` 先试算（基类默认原样返回，仅 `diff` 族真正试算，`editblock_coder.py:38-39`），再 `prepare_to_edit()` 做权限/新文件确认，最后才 `apply_edits()` 落盘（`apply_updates`，2296-2304）；`udiff/patch/whole` 的 dry-run 实际是空转，失败发生在落盘过程中；
- 编辑目标必须已在 chat 中、或用户逐次确认新建；gitignore 命中的路径跳过（`allowed_to_edit`，2191-2220）；
- 同一轮内同文件多块按顺序应用，pass/fail 分账。

### 1.3 apply 失败的降级链

Aider 的容错是分层的，外层是"尽量别让模型重写"，内层是"尽量把近似文本按下去"：

1. **精确匹配** → `perfect_replace`；失败则 `perfect_or_whitespace`（容忍统一缩进差，`editblock_coder.py:134-150`）。
2. **去掉 SEARCH 首行空行**再试（168-173）。
3. **`...` 分段匹配**：SEARCH/REPLACE 里成对的 `...` 作为省略锚点，逐段精确替换；不成对/不匹配抛 `Unpaired ...` / `Unmatched ...`（190-240）。
4. `replace_closest_edit_distance` 存在但当前被 `return` 短路，**未启用**（183-187）。
5. 路径不存在或内容对不上时，**遍历 chat 内所有其它文件**再试（`apply_edits`，47-62）——防模型写错文件名。
6. `search_replace.py` 还提供 `git_cherry_pick` 与 `diff-match-patch` 策略及 `strip_blank_lines`/`relative_indent` 预处理（528-577），但 `do_replace` 主路径只走 1-3。

udiff 侧不降级，只做两件事：先按 `path+hunk` 去重（`udiff_coder.py:75-90`），再对每个 hunk 给 **结构化错误**：`UnifiedDiffNoMatch`（附原文行数与原文块）或 `UnifiedDiffNotUnique`（附重复行号，提示补上下文）（11-36）。部分 hunk 成功时追加 `"Note: some hunks did apply successfully..."`（37-39、118-120）。

### 1.4 失败后的 reflection 与上限

- `apply_updates()` 捕获 `ValueError` → `num_malformed_responses += 1` → 打印 `"The LLM did not conform to the edit format."` + 文档 URL + 错误正文 → 把错误正文塞进 `self.reflected_message` → 返回（`base_coder.py:2305-2316`）。
- `run_one()` 的循环：`while message:` → `send_message(message)` → 若 `reflected_message` 非空则把它当**下一条 user 消息**重发；`num_reflections >= max_reflections(3)` 时告警停止（`base_coder.py:924-944`）。
- 失败消息本身是"教学式"的：`find_similar_lines` 给出 `Did you mean to match some of these actual lines from {path}?`；若 REPLACE 内容已在文件中则提示 `Are you sure you need this block?`；若同轮其它块成功则明确说"不要重发这些，只回修失败块"（`editblock_coder.py:95-124`）。
- 反射计数是 **整个 coder 生命周期累计**，不是每轮重置；context 模式也复用它做文件重选。
- 上限耗尽的语义是"停下等用户"，不是"回滚"；已成功落盘的块不回退。

### 1.5 repo map：生成与 token 控制

- 入口 `RepoMap.get_repo_map()`（`repomap.py:103-160`）。`max_map_tokens<=0` 直接关闭；无 `other_files` 关闭。
- 预算三档：`--map-tokens` 显式值；否则 `get_repo_map_tokens()` = `max_input_tokens/8`，夹在 1024..4096（`models.py:782-789`）；**chat 为空时**目标改为 `min(map_tokens*map_mul_no_files(默认8), context-4096)`（`repomap.py:123-132`）。
- 生成：tree-sitter 抽 def/ref → `networkx.MultiDiGraph` 建"引用者→定义者"边 → 权重乘子（被 mention 的标识符 ×10、长 snake/camel 标识符 ×10、下划线开头 ×0.1、定义超过 5 处 ×0.1、引用者在 chat 中 ×50、引用次数取 `sqrt` 防刷）→ 带 personalization 的 `pagerank`（`repomap.py:463-530`）。
- 截断：对按 rank 排序的 tag 前缀做 **二分搜索**，每次 `to_tree()` 渲染后计 token，误差 <15% 即停，取不超过预算的最大树（655-707）。README/CI/包管理等固定重要文件无条件置顶（`special.py`），排序后 `to_tree` 逐文件渲染并插入 `⋮...` 省略行（710+）。
- 缓存：按 chat/other/预算/mentioned 列表做 key，`refresh=auto` 仅在生成耗时 >1s 时启用缓存；递归过深则永久关闭 map（`repomap.py:138-145`）。
- map 以 user 消息注入，`repo_content_prefix` 明说"只读，要改请先加进 chat"（`base_prompts.py:45-49`）。

### 1.6 architect / editor 双模型

- 数据层：`Model` 持有 `weak_model` 与 `editor_model`；`get_weak_model` 未配置或同名时回落为自身（`models.py:603-623`），`get_editor_model` 同理（625-645）。
- `ArchitectCoder.reply_completed()`（`architect_coder.py:10-47`）：
  1. architect 阶段只产出自然语言方案（`ArchitectPrompts` 明令 "DO NOT show the entire updated function/file"，`architect_prompts.py:7-18`）；
  2. 除非 `auto_accept_architect`，先弹 `Edit the files?`；
  3. 用 `editor_model` + `editor_edit_format` 新建一个 **editor Coder**，强制 `map_tokens=0`、`suggest_shell_commands=False`、`cache_prompts=False`、空 `done/cur` 历史，把 architect 全文作为唯一 user 消息跑一轮；
  4. editor 结束后把 `"I made those changes to the files."` 写回主 coder，并把成本/commit 计数并回。
- 两个 coder 共享同一个 `io` 与工作区，但 **不共享对话历史**：architect 看不到 editor 的工具输出，editor 也看不到 architect 的推理过程，只看到最终方案。这是刻意的"方案/执行"隔离。
- `--auto-accept-architect` 默认 **True**（`args.py:178-183`），即默认自动进入编辑；交互确认是可选降级。
- 成本与延迟翻倍，文档明说只对"强推理弱编辑"模型划算（`aider/website/docs/usage/modes.md:113-140`）。

### 1.7 lint / test 自动修复循环

- 触发点：`apply_updates()` 成功且有 `edited` 之后（`base_coder.py:1599-1626`）。
- lint：对每个被编辑文件跑语言对应 linter（内置 Python，或 `--lint-cmd` / `--lint "lang: cmd"`）；先 `auto_commit(context="Ran the linter")` 留检查点，再 `confirm_ask("Attempt to fix lint errors?")`，同意则 `reflected_message = lint_errors` 重发。
- test：`auto_test` 开启时跑 `test_cmd`，非零输出同样确认后反射。
- lint 结果另存 `lint_outcome`/`test_outcome` 供提交信息使用；编辑前有 `dirty_commit()` 保证工作区可回退。
- 顺序固定：apply → commit → lint → shell 建议 → test；lint 失败会 `return`，跳过 shell 与 test。

### 1.8 /architect 的两种语义

- `/architect`（无参）→ `cmd_chat_mode("architect")`，**持续**切到 architect/editor 双模型模式；
- `/architect <msg>`（带参）→ 用 `Coder.create(edit_format="architect", summarize_from_coder=False)` 建一个一次性 coder 跑该消息，跑完回落（`commands.py:1206-1222`）；
- 切换格式时若历史非空，默认摘要旧历史；`/architect` 带参路径显式关闭摘要，说明"一次性"场景不重写历史。
- `/architect` 与 `--architect` 等价于设置 `edit_format="architect"`，不是独立开关位。

---

## 2. SWE-agent

### 2.1 配置结构

三层：

1. `sweagent/tools/bundle.py:12-14`：`BundleConfig{tools: dict[str, dict], state_command: str|None}`，从每个 bundle 目录的 `config.yaml` 读入；`Bundle{path, hidden_tools}`，`hidden_tools` 必须是已声明工具的子集（`validate_tools`，22-38）。
2. `sweagent/tools/commands.py:34-49`：`Argument{name, type, items, description, required, enum, argument_format}`。
3. 同文件 `Command{name, docstring, signature, end_name, arguments}`；`signature` 必须覆盖全部参数名（`<arg>` `[<arg>]` `{arg}` `--arg` 四种写法），否则构建 `invoke_format` 时抛错（80-105）。校验器还要求必填参数排在可选参数前、参数名唯一且匹配 `[a-zA-Z_][a-zA-Z0-9_-]*`、`invoke_format` 的占位符集合与参数集合完全相等（155-190）。
4. `sweagent/tools/tools.py:75-160`：`ToolConfig` 是总装：`filter`、`bundles`、`propagate_env_variables`、`env_variables`、`registry_variables`、`submit_command`（默认 `"submit"`）、`parse_function`、`enable_bash_tool`、`format_error_template`、`command_docs`、`execution_timeout=30`、`install_timeout=300`、`total_execution_timeout=1800`、`max_consecutive_execution_timeouts=3`。
5. `ToolFilterConfig`（29-55）：`blocklist` 前缀匹配（vim/less/tail -f/make…）、`blocklist_standalone` 精确匹配（python/bash/sh…）、`block_unless_regex`（radare2 仅允许 `-c` 形式）、`blocklist_error_template`。
6. 同名工具跨 bundle 重复直接 `ValueError`（`tools.py:180-190`），避免覆盖歧义。

`Command.get_function_calling_tool()`（`sweagent/tools/commands.py:133-156`）把声明转成 OpenAI function schema；`generate_command_docs()`（`sweagent/tools/utils.py:75-110`）转成人类可读文档：

```
name:
  docstring: ...
  signature: ...
  arguments:
    - arg (type) [required|optional]: description
```

这份文档只经 `{{command_docs}}` 注入 system template（`config/sweagent_0_7/07.yaml:11`），**声明即提示**。

### 2.2 工具是怎么"挂载"的

- bundle 目录被上传到容器 `/root/tools/<name>`，`bin/` 加入 PATH 并 `chmod +x`，`install.sh` 执行，`which <tool>` 逐个校验可用（`tools.py:252-310`）。
- `state_command` 每步执行，返回 JSON（如 `{"open_file": ..., "working_dir": ...}`），其结果并入模板变量（`agents.py:667-673`、`tools.py:155-162`）。
- 多行工具用 `end_name` + heredoc；`guard_multiline_input` 给首行补 `<< '<end_name>'`，防 shell 吃掉正文（`utils.py:8-30`）。
- `hidden_tools` 把 bundle 内指定工具从 `commands` 中整体剔除——文档与执行都不出现，用于从共享 bundle 中只暴露子集（`bundle.py:32-38`、`bundle.py:41-46`）。

### 2.3 ACI 设计原则（`docs/background/aci.md`）

官方四条，原文很硬：

1. 编辑命令触发 linter；`windowed_edit_linting` 变体在出现**新增**语法错时 `wf.undo_edit()` 回滚并 `exit(1)`，即语法错不生效；
2. 自建文件查看器，每屏只显示 100 行，配 `scroll_up/scroll_down/search`，而不是 `cat`；
3. 目录搜索只列**命中文件名**，多给上下文反而更差；
4. 空输出返回固定句 `"Your command ran successfully and did not produce any output."`。

配套工程化体现：

- `MAX_RESPONSE_LEN = 16000`，超长即 `<response clipped><NOTE>...use grep -n...`（`tools/edit_anthropic/bin/str_replace_editor:28,57-63`）；
- `view` 用 6 宽行号 + `cat -n` 措辞（`_make_output`，674-687）；
- 大 Python 文件走 filemap 省略函数体，并明确提示"被省略，请用 view_range"（493-508）；
- 编辑后回显 ±4 行 snippet + `"Review the changes..."`，而非整文件；
- `old_str` 必须唯一：0 次报 `did not appear verbatim`，多次报重复行号（526-535）；
- 两个编辑器的 lint 语义不同：`windowed_edit_linting/bin/edit` 前后各跑一次 flake8，只报**本次替换窗口**内的新错，旧错由 `previous_errors_string` 扣掉（94-119），有新错就回滚；`str_replace_editor` 同样前后过滤（100-180、556-575）但**已落盘不回滚**，只在末尾追加 `<NOTE>...<ERRORS>` 要求重改。

### 2.4 循环与终止

`DefaultAgent.run()` 是 `while not step_output.done: step()`（`agents.py:1284-1287`；`RetryAgent.run()` 另有同名外层循环，413-433），**没有固定步数上限**。`done` 只由以下路径置真：

| 触发 | 机制 | 结果 |
|---|---|---|
| `submit` 命令 | 脚本打印 `<<SWE_AGENT_SUBMISSION>>` + patch；`check_for_submission_cmd` 命中后读 `/root/model.patch`（`tools.py:372-376`、`agents.py:870-905`） | `done=True`，`exit_status="submitted"` |
| 裸 `exit` | `handle_action` 字符串比较（936-960） | `done=True`，`exit_status="exit_command"` |
| `exit_forfeit` | 脚本 echo `###SWE-AGENT-EXIT-FORFEIT###`，`handle_action` 识别后抛 `_ExitForfeit`（`tools/forfeit/bin/*`、`agents.py:1001-1005`） | 自动提交 + `exit_forfeit` |
| 格式化/屏蔽/bash 语法错 | `max_requeries=3` 次 requery（`forward_with_handling`，1090-1210） | 超限 → 自动提交 + `exit_format` |
| 连续命令超时 | `max_consecutive_execution_timeouts=3`（`agents.py:975-995`） | `exit_command_timeout` |
| 总执行时长 | `total_execution_timeout`（默认 1800s） | `exit_total_execution_time` |
| 上下文/花费/API/环境错误 | 各自异常分支 | `exit_context` / `exit_cost` / `exit_api` / `exit_environment_error` |

**自动提交**（`attempt_autosubmission_after_error`，815-870）：除 `TotalCostLimitExceededError` 外，所有退出都先尝试 `git add -A && git diff --cached > /root/model.patch` 再读文件作为 submission；运行时已死则从上一 step 的 state.diff 兜底。也就是说 **失败不丢工作**，退出码只用于统计。

`submit` 可配置 "提交审查"：`review_on_submit_m` 让第一次 `submit` 只回显 diff + 审查清单，`SUBMIT_STAGE` 自增，第二次才真正提交（`tools/review_on_submit_m/bin/submit:30-46`）。这是把"自检"编码进终止协议。

### 2.5 历史处理

- 一步的产物是 `StepOutput`：`thought/action/output/observation/execution_time/done/exit_status/submission/state/tool_calls/thinking_blocks`（`sweagent/types.py:15-31`）。
- 写历史时拆两条：assistant 的 action 原文 + 按模板包装的 observation（`add_step_to_history`，714-750）。observation 为空用 `next_step_no_output_template`；超 `max_observation_length=100_000` 字符用截断模板并报 `elided_chars`；function calling 下 observation 变 `role: "tool"` 并带 `tool_call_ids`（687-712）。
- `LastNObservations` 只保留最近 n 条 observation，其余替换为 `"Old environment output: (n lines omitted)"`，第一条（instance template）永不留；`polling` 控制几轮才收缩一次以保 prompt cache；`keep_output`/`remove_output` 标签可逐条豁免（`history_processors.py:85-175`）。
- `TagToolCallObservations` 可按工具名打 `keep_output`，让 `submit` 的 diff 不被压缩（同文件 178-210）。
- `ClosedWindowHistoryProcessor` 把非当前窗口的 view 结果折叠成"多少行"。压缩发生在**发送前**，trajectory 里始终保留原文。

### 2.6 观察文本结构

- 统一包在 `OBSERVATION:\n{{observation}}`（`config/default.yaml:28-30`）；空输出有固定句；截断有固定 `<NOTE>` 句。
- 工具输出是**纯 stdout 文本**，不套 JSON；错误也是自然语言祈使句，靠 `sys.exit(15/16/161…)` 区分错误类。
- 结构化信息只走两条侧路：`state_command` 的 JSON 注入模板变量；`tool_calls`/`tool_call_ids` 走协议字段。
- 特殊控制标记：`###SWE-AGENT-RETRY-WITH-OUTPUT###`（重问并带输出）、`###SWE-AGENT-RETRY-WITHOUT-OUTPUT###`（静默重问）、`###SWE-AGENT-EXIT-FORFEIT###`、`<<SWE_AGENT_SUBMISSION>>`。工具脚本可主动操控循环。
- `<NOTE>` / `<ERRORS>` / `<IMPORTANT>` 是给模型的注意力标签，不是 XML 解析目标。

---

## 3. 两者观察文本契约对照

| 约定 | Aider | SWE-agent |
|---|---|---|
| 角色 | 工具结果作为 `user` 消息；assistant 用固定 ack（`"Ok, any changes..."`）闭合 | observation 作为 `user`（或 `tool`）消息，无 ack |
| 前缀 | 分场景硬编码：`Applied edit to {path}`、`## Running: {cmd}`、`The LLM did not conform...` | 统一模板 `OBSERVATION:`，空输出固定句 |
| 错误结构 | 专用异常文本类：`UnifiedDiffNoMatch`/`UnifiedDiffNotUnique`/`Bad/missing filename`/`Unpaired ...` | 错误模板 + `bash -n` 输出 + 退出码；flake8 输出裁剪到替换窗口 |
| 截断 | 靠整文件/整块替换天然受限；超 context 走 `show_exhausted_error` 并列出 token 账 | 100k 字符截断模板 + 工具内 16k 截断 + 历史压缩 |
| 成功信号 | 无编辑且无 reflection 即静默结束 | 只有 `submit`/`exit` 才算结束；普通成功仅是一步 observation |
| 状态注入 | chat 文件全文、repo map、只读文件前缀 | `_state` JSON（open_file/working_dir）、`{{command_docs}}` |
| 控制标记 | 无 | 4 个 `###...###` / `<<...>>` 标记 |

共性：**成功信号极简、失败信号极详**；都避免把工具结果做成需要二次解析的结构（Aider 是给人看的文本，SWE-agent 是给模型看的文本）。差异：Aider 的"成功"没有显式终止，SWE-agent 的"成功"必须由模型显式声明。

---

## 4. 对"工具声明是 Profile 契约、可整体替换"的启示

1. **声明的粒度应该是一整个 ACI，而不是 name + JSON Schema。** 两仓库的最小可替换单元都包含：调用形态（带内文本 / 带外命令）、参数模式、说明文本、解析器、执行器/应用器、结果渲染器、失败文案、终止语义。WitCode 的 `ToolDeclaration` 若只存 JSON Schema，换 Profile 时 parser 与应用器仍留在核心里，就等于"换脑子不换手"。
2. **格式与提示必须同包。** Aider 把 `edit_format`、`gpt_prompts`、`get_edits`、`apply_edits` 放进同一个类，并在格式变化时摘要旧历史（`base_coder.py:154-170`），因为格式是"模型行为契约"而非纯数据。Profile 切换需要同等的 `parse_contract_version` 与历史兼容策略，否则旧 assistant 消息会教坏新 parser。
3. **声明要能表达"模型输出通道"。** Aider 全部走正文，SWE-agent 支持 function calling 与正文两种 parser（`tools.py:112-118`），且禁用 bash 工具时强制要求结构化 parser（207-210）。WitCode 应显式声明 `channel: text|function_call|command`，并让 loop 在通道与模型能力不匹配时拒绝挂载，而不是运行时猜。
4. **终止是声明的一部分。** SWE-agent 的 `submit_command` 是 `ToolConfig` 字段，`submit`/`exit`/`exit_forfeit` 都是普通工具；Aider 则完全没有终止工具，靠"本轮没编辑"隐式结束——后者在多子代理、长任务里不够。WitCode 的 `loop_policy.termination_conditions` 应引用 **已声明工具 id**，并规定：终止工具必须无副作用、幂等、可被宿主识别（不必依赖字符串标记）。
5. **失败分类应由宿主统一，声明只提供文案与模板。** 两仓库都把"哪类错可重试"写在宿主侧（Aider 的 `EXCEPTIONS` 表，`exceptions.py:10-52`；SWE-agent 的 `forward_with_handling` 分支），声明只提供错误模板。WitCode 若让插件自定义重试判定，审批/沙箱流水线会被绕过；正确切分是：**声明 = 错误码 + 文案 + 是否可重问；loop_policy = 预算与终止；宿主 = 实际判定与执行**。
6. **"整体替换"需要一致性校验。** Aider 的 `UnknownEditFormat` 在启动期就失败；SWE-agent 在 pydantic 校验期检查参数顺序、签名占位符、重名工具、隐藏工具存在性。WitCode 挂载 Profile 时应做同等的静态校验（parser 与工具集互相覆盖、终止工具存在、声明格式版本匹配），失败即拒绝挂载。

---

## 5. 失败重试与模型 fallback

### 5.1 Aider

- **API 层**：`send_message` 对 litellm 异常分类，`retry=True` 的做指数退避（0.125s 起，翻倍），超过 `RETRY_TIMEOUT` 停；`ContextWindowExceededError` 直接走 exhausted 分支（`base_coder.py:1461-1495`、`exceptions.py`）。认证/NotFound/权限类不重试。
- **格式层**：reflection 最多 3 次（见 1.4）。
- **模型层**：**没有主模型自动 fallback**。`weak_model` 只用于 commit message 与历史摘要；`ChatSummary` 持有 `[weak, main]` 列表，逐个 `try`，前一个抛异常才用后一个，全失败才抛 `ValueError`（`history.py:114-123`）。`editor_model` 只在 architect 模式出现。三者都在启动时静态解析（`models.py:361-369`），运行中不换。
- 语义上 weak 是"便宜但够用"，不是"降级备用"；editor 是"分工"，不是"重试"。

### 5.2 SWE-agent

- **调用层**：`RetryConfig{retries, min_wait=10, max_wait=120}` + `tenacity` 随机指数退避，`retry_if_not_exception_type` 排除不可重试异常（`models.py:795-832`）。
- **格式层**：`max_requeries=3`；超限不是失败退出，而是自动提交已有 diff 并标 `exit_format`。
- **模型层**：两条路——
  - `GenericAPIModelConfig.fallbacks: list[dict]` 直接透传 litellm 的 fallback 机制（`models.py:117-121`）；
  - `RetryAgent` 跑多个 `DefaultAgentConfig`（可不同模型/不同工具），由 `ScoreRetryLoop`（评审模型打分，`accept_score`/`max_accepts`/`max_attempts`）或 `ChooserRetryLoop` 选最优 attempt，带 `cost_limit` 与 `min_budget_for_new_attempt`（`reviewer.py:180-237`）。
- 所有 attempt 共享同一容器，前一次的 diff 可能残留；靠评审与 `git diff` 选优，不靠回滚。

---

## 6. 借鉴建议（映射到规格书章节）

**建议 1（tool_declaration）：把 `ToolDeclaration` 定义为 ACI 包，而非 schema。**
字段至少：`id`、`channel(text|function_call|command)`、`signature`、`args[]`（含 `format` 模板）、`docstring`、`when_to_use`、`parser_ref`、`normalizer_ref`、`error_codes[]`（含 `retryable` 与文案模板）、`terminating: bool`、`side_effects`。参考 `tools/windowed/config.yaml` 的 signature+arguments 与 `editor_anthropic` 的 enum/argument_format。宿主保留 parser/normalizer 的实现槽，Profile 只引用版本化实现，防止"换声明不换手"。

**建议 2（loop_policy）：把重试预算与终止做成显式策略对象。**
`RetryPolicy` 需有 `by_error_class`（`format`/`blocked_action`/`syntax`/`timeout`/`api`）、`max_requeries`、`reflection_template`、`on_exhausted(abort|autosubmit|handoff)`。参考 `DefaultAgentConfig.max_requeries=3` 与 `forward_with_handling` 的"可重问 vs 可退出"二分。`termination_conditions` 引用工具 id，并含 `submit`/`exit`/`forfeit` 三个必备语义；`max_rounds` 之外补 `max_consecutive_timeouts`、`total_wall_clock` 与 `max_cost`。

**建议 3（Engine Profile 校验）：挂载期静态一致性检查，失败即拒绝挂载。**
仿 `sweagent/tools/commands.py:168-190` 与 `sweagent/tools/tools.py:180-206`：终止工具必须存在且 `terminating=true`；parser 支持的 channel 必须覆盖所有声明；参数占位符与 signature 完全一致；工具 id 全局唯一；Profile 声明的 `parse_contract_version` 与宿主兼容；`edit_format` 变化时按 `base_coder.py:154-170` 摘要旧历史或标记"下一轮重述格式"。没有这层校验，"整体替换"会把不一致推迟到运行中爆出。

**建议 4（observation 契约）：成功/失败/截断/空输出四态归一化，由宿主渲染。**
统一 `tool_result{status, code, summary, body, truncated, artifacts}`，宿主按 Profile 的模板渲染为观察文本；空输出用固定句，超限按字符预算截断并附"缩小输出"提示（参考 `next_step_truncated_observation_template` 与 `max_observation_length`）。插件只产出 `body`，不得自拼角色消息，这样审批/沙箱才能统一插入。

**建议 5（强弱模型）：把 weak/editor 建模为 Profile 内的角色绑定，与故障接力分开。**
`EngineProfile` 可声明 `roles: {main, weak, editor}`（各自 model + 适配的 tool_declaration 子集），architect 模式即"main 只读 + editor 写"的双阶段，参考 `architect_coder.py` 的隔离（不共享历史、editor 强制 `map_tokens=0`、只传方案全文）。故障接力则是 `RetryPolicy.on_exhausted=handoff` 走伙伴列表，二者不要复用同一字段——Aider 的 weak 不是 fallback，SWE-agent 的 fallback 与评审重跑也不是同一层。

---

## 7. 差异与风险

1. **提示与解析器耦合在代码里。** Aider 的格式类是 Python，prompt 改动和解析器改动无法分离评审；WitCode 若用 YAML 声明 + 版本化实现槽，需要额外的 conformance 测试集（每个 channel × 每种错误码至少一例），否则"可替换"会退化成"可声明但不可用"。
2. **Aider 无终止工具。** 它的"这轮没编辑就停"依赖交互式用户；WitCode 有子代理和伙伴，必须补 `submit`/`exit`，否则子代理不会自行收敛。
3. **SWE-agent 的工具依赖容器 shell。** bundle 安装、PATH、heredoc、`_state` 都以 Linux 容器为前提；WitCode 沙箱后端可插拔，`ToolDeclaration` 需要 `requires: {shell, os, runtime}` 与安装钩子，否则换沙箱后端即失效。
4. **两者都是单 agent。** 没有子代理写冲突、伙伴只读、Profile 热切换的先例；Aider 的 `allowed_to_edit` 只做"在不在 chat / 是否 gitignore / 是否确认新建"三件事，粒度远低于 `SideEffectDeclaration`，不能直接照搬。
5. **Aider 的反射计数是全生命周期累计。** 长会话里 3 次很容易被早前的格式抖动耗光；WitCode 应按"连续失败"计数并在一轮成功编辑后重置，否则会过早停摆。
6. **SWE-agent 的自动提交会把半成品 diff 当交付。** 失败退出也 `submitted`，下游若不看 `exit_status` 会误判成功；WitCode 的 `StepResult` 必须把 `exit_status` 与 `submission` 分开，并让审批策略决定是否接受半成品。
7. **token 控制的静态假设。** Aider 的 map 预算是"上下文的 1/8，1024..4096"，SWE-agent 的 observation 上限是硬编码 100k 字符；WitCode 有总预算护栏但缺每轮上下文预算，直接照搬会在大仓库或长输出工具上爆窗。
8. **architect 自动接受默认开启。** Aider 默认 `auto_accept_architect=True`，编辑不经确认；WitCode 若把 architect 映射成 Profile 而非模式，需明确它受 `approval_policy` 约束还是绕过。

---

## 8. 关键路径索引

Aider：

- 格式注册与工厂：`aider/coders/__init__.py:19-37`、`aider/coders/base_coder.py:125-201`
- 反射循环与上限：`aider/coders/base_coder.py:101,924-944,2296-2316`
- 应用失败文案：`aider/coders/editblock_coder.py:47-124,157-240,364-402`
- udiff 错误：`aider/coders/udiff_coder.py:11-39,72-120`
- repo map：`aider/repomap.py:103-160,463-530,629-707,710-760`、`aider/models.py:782-789`、`aider/special.py`
- architect/editor：`aider/coders/architect_coder.py:10-47`、`aider/coders/architect_prompts.py`、`aider/models.py:603-645`、`aider/commands.py:1190-1222`
- lint/test：`aider/coders/base_coder.py:1599-1626,1681-1696`、`aider/linter.py`、`aider/commands.py:993-1011`
- weak 摘要回落：`aider/history.py:114-123`
- API 异常分类：`aider/exceptions.py:10-52`

SWE-agent：

- 工具 schema：`sweagent/tools/tools.py:29-160`、`sweagent/tools/commands.py:34-205`、`sweagent/tools/bundle.py:12-45`、`sweagent/tools/utils.py:75-110`
- ACI 原则：`docs/background/aci.md`
- 终止：`sweagent/agent/agents.py:813-960,1062-1210`、`tools/submit/config.yaml`、`tools/forfeit/config.yaml`
- 历史与压缩：`sweagent/agent/history_processors.py:85-175`、`sweagent/agent/agents.py:687-750`、`sweagent/agent/agents.py:60-147`
- 观察与 lint：`tools/edit_anthropic/bin/str_replace_editor:28-63,100-180,493-596,674-687`
- 模型重试/fallback：`sweagent/agent/models.py:56-121,795-832`、`sweagent/agent/reviewer.py:180-237`
