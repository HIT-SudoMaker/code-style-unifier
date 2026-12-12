# CSU 使用说明

本文面向使用 CLI 或 Agent 审查项目的读者。源码要求见[编码规范](coding_standards.md)，库调用及结果结构见[技术参考](technical.md)。

## 安装

CLI 和 skill 的安装及调用入口见 [README](../README.md#installation)。

按所用版本配套阅读文档。升级时整体替换官方构件；目标项目的源码、Authority 和审查记录独立保存。
项目适配由负责人维护 Authority，不通过编辑安装目录中的二进制、规范或 skill 改变规则。
产品源码开发按独立候选和版本审查处理，不将修改后的副本作为原官方版本使用。
这一部署约定不改变许可证；归档校验和用于核对下载文件，CLI 不逐文件验证解压后的安装目录。

## 首次接入与 Authority 准备

项目 Authority 的约定位置是 `<项目根目录>/.csu/authority/authority.json`，CLI 仍须显式传入 `--authority`。
CSU Review skill 优先使用指定路径，否则检查这个约定位置；目录存在不代表输入文件完整有效。
直接运行 CLI 不创建记录目录。skill 和它附带的[可选调用器](#持续审查)会保存运行记录。

选定文件缺失时，CLI 返回带准备指引的 `Rejected`，退出码 2，尚未扫描源码；Agent 则先执行只读项目摸底，
整理受检范围、语言、入口、依赖声明、已有说明，以及编写 Authority 所需的候选事实、来源和待确认问题。
这相当于首次接入的预热，不是正式审查结论，也不证明已理解完整业务或运行行为。
事实确认后再创建 Authority 并重新审查；已有文件不可读、格式损坏或版本不兼容时，应修正输入，不回退为空 Authority。

有效 Authority 中事实不全（如 `dependency_authority: null`）仍执行正常审查。已证明的问题保留；
受阻数量表示文件与检查类别的组合，不能解释为设计缺陷数量。补事实和扩展工具能力是不同的下一步。
具体摸底步骤见 [Authority 准备指引](../.agents/skills/csu-review/references/preparation.md)。

## 完成第一次审查

下面是一个独立的教学项目：作者约定 `distance` 使用后缀 `m`，源码只有一个距离值。
它说明输入格式，不提供可直接套用到其他项目的业务事实。

```text
example/
├── .csu/authority/authority.json
└── src/distance.py
```

将以下内容保存为 `src/distance.py`：

```python
distance_m = 1
```

将作者确认的示例事实保存为 `.csu/authority/authority.json`：

```json
{
  "schema_version": 4,
  "public_callables": {},
  "token_vocabulary": ["distance"],
  "quantity_concepts": {"distance": ["m"]},
  "header_languages": {},
  "external_fixed_identifiers": [],
  "dependency_authority": null
}
```

在 `example` 目录运行：

```bash
csu review --authority .csu/authority --workspace src --format human
```

这个示例应得到完整、无问题的封存结果，退出码为 0。
真实项目的六类事实用途和影响限制见[编码规范 §1.1](coding_standards.md#11-规则依据)。缺失事实可能产生待确认或受阻状态；负责人应先回答相应问题，再开始新一轮审查。

## 选择 Authority 与范围

`--authority` 接收含 `authority.json` 的目录；`--workspace` 接收待审查的源码根目录。
CLI 路径相对当前工作目录解释，Authority 内的源码路径相对审查范围解释。
例如 `--workspace src` 下的 `src/api/velocity.h`，在 `header_languages` 或 `public_callables` 中写为 `api/velocity.h`。
改变范围后应重新核对这些路径；项目根目录和审查范围可以不同。

Authority 输入使用 schema 4；审查 JSON 也使用 schema 4，两者独立管理。schema 3 输入会被拒绝。
CSU 仓库的 `verification/authorities/self-review` 只用于产品自检，不是其他项目的默认配置。
输入文件的完整形状及接纳条件见[技术参考：输入合同](technical.md#输入合同)。

## 注释与文档检查

普通注释与原生文档都检查自然语言正文，包括摘要、参数解释和其他说明：

| 内容 | 结果 |
|---|---|
| 中文句号或识别为英文句末的句点 | 硬违规 |
| 正文中的中英文圆括号 | 待确认，由负责人判断技术必要性 |
| URL、路径、版本号和小数中的点号，以及明确的行内代码、代码块和链接目标 | 作为技术文本保留 |

链接显示文字仍受检；Markdown 文件和普通字符串不属于这项源码正文检查。
负责人可以保留有技术必要性的括号，但确认理由不会消除后续审查中的待确认项。
参数名称对应和最短列对齐仍按[文档规则](coding_standards.md#4-文档与返回说明)检查。

## 审查依赖声明

在 Authority 的 `dependency_authority` 中登记项目负责人确认的依赖事实，例如：

```json
"dependency_authority": {
  "python_standard_library": ["os", "sys"],
  "python_third_party": ["numpy"],
  "python_project_roots": ["my_project"],
  "python_reorder_safe": false,
  "rust_reorder_safe": false
}
```

这里展示的是 Authority 的一个字段，须放入完整输入对象；示例列表不是通用依赖清单。
Python 列表填写单个导入根名，如 `numpy`，不填 `numpy.linalg` 或文件路径；三个列表不能重叠。
CSU 不根据本机安装环境猜测分类。`__future__` 特性声明有独立位置规则。

两个 `reorder_safe` 字段默认 `false`，分别表示负责人是否确认 Python 导入或 Rust `use` 可以安全重排。
只有确认后才设为 `true`，以启用相应排序及布局检查；不能只为消除 `Blocked` 而开启。
关闭重排检查仍保留可独立证明的问题，例如通配导入，以及无法完成的检查所对应的受阻记录。
详细规则见[编码规范 §5](coding_standards.md#5-依赖声明)。

依赖检查受阻时，按原因处理：

| 原因 | 下一步 |
|---|---|
| Python 导入根尚未分类 | 由负责人确认归属，补入对应列表后重新审查 |
| Python 单条声明混合多个依赖类别 | 按语义核对并拆分声明；当前工具不自动改写这种布局 |
| Rust `use` 含当前解析逻辑不能识别的成员 | 保留受阻记录；已识别的相邻成员和子列表仍可独立报告问题 |
| C/C++ 依赖顺序涉及目标或预处理条件 | 当前 Authority 没有可补齐此能力的字段，需要扩展工具支持 |

受阻范围不抵消其他已证明的违规，例如 C++ 模块声明位置错误。

## 读取结果

| 退出码 | 结果 | 下一步 |
|---:|---|---|
| 0 | `Sealed + Complete + Clean` | 在当前规则和范围内通过；继续项目自己的构建、测试与其他审查 |
| 1 | `Sealed + Complete + Findings` | 按位置检查硬违规，并回答待确认问题中的负责人问题 |
| 2 | `Incomplete`、`Rejected`、`Failed`，或输出失败 | 先读受阻原因、错误字段和 stderr，确定缺少的事实或失败步骤 |

`Incomplete` 中已经证明的问题仍然有效；零问题不能代替完整性。
Seal 标识本次审查的语义证据，不证明运行时行为、架构质量或科学结论。

自动化使用 JSON 输出：

```bash
csu review --authority .csu/authority --workspace src --format json
```

CLI 只向 stdout 输出结果，不自动创建报告文件；输出错误可能写入 stderr。
自动化调用应分别保存完整 stdout、stderr 和退出码，校验终态与字段一致性，并同时检查完整性和问题数量。
不要把终端截断的 JSON 或退出码 2 单独解释为源码审查结论。字段说明见[技术参考：结果与身份](technical.md#结果与身份)。

## 通过 Agent 使用

安装后在 Codex 使用 `$csu-review`，在 Claude Code 使用 `/csu-review`，并给出范围和 Authority。

也可以请 Agent 解读已有结果。结论只适用于记录中对应的输入。
未指定 Authority 时，Agent 使用项目默认位置。文件缺失时执行上述准备流程。
缺少可执行文件、审查范围或完整输出时，Agent 会说明缺少的输入或证据。

[CSU Review](../.agents/skills/csu-review/SKILL.md) 负责调用、捕获和解释结果；文件命名与捕获失败处理由该 skill 统一维护。
审查保持源码只读；需要修复或登记事实时，按单独授权的[修复指引](../.agents/skills/csu-review/references/remediation.md)继续。

## 持续审查

安装 CSU Review，将 `csu` 加入 PATH。从项目根用 Python 3.9 或更高版本运行调用器。
示例使用项目内的 `.agents` 安装路径。使用 Claude Code 或全局安装时，换成实际的 `review.py` 路径。

```bash
python -B .agents/skills/csu-review/scripts/review.py --project-root . --workspace src --workspace tests
```

调用器依次审查各范围，返回最大的退出码。按需指定参数。

| 参数 | 用途 |
|---|---|
| `--project-root` | 指定实际项目根，确定记录位置 |
| `--workspace` | 指定相对项目根的目录或绝对路径，可重复传入，支持外部快照 |
| `--executable` | 指定原生程序，默认从 PATH 查找 `csu` |
| `--authority` | 指定含 `authority.json` 的目录，默认使用项目下的 `.csu/authority` |

项目自行筛选依赖、构造快照并执行额外复核。

### 接收编辑器事件

每个项目启动一个带 `--events` 的会话。编辑器负责监视文件，并向标准输入逐行发送 UTF-8 JSON。
忽略 `.csu/runs/` 下的写入，继续通知 Authority 的修改。

| 何时发送 | 一行输入 | 对审查的影响 |
|---|---|---|
| 打开项目、切换分支或批量改名 | `{"event":"auto"}` | 请求全部已配置范围 |
| 保存源码 | `{"path":"src/example.py"}` | 只请求包含该文件的范围，合并同范围待执行的自动请求 |
| 手动检查测试代码 | `{"event":"manual","workspace":"tests"}` | 替代同范围尚未启动的自动请求，保留每次手动请求 |
| 撤销测试范围的自动审查 | `{"event":"cancel","workspace":"tests"}` | 取消排队中的自动请求，使该范围较早的反馈过期 |

### 核对反馈状态

文件变化时撤下旧反馈。`RUN.txt` 记录发布时的状态。显示结果前，核对会话、范围和请求代次，再读取最新反馈的 `state`。

| 状态 | 编辑器如何处理 |
|---|---|
| `current` | 读取 `disposition` 和[审查终态](#读取结果)，只有 `clean` 表示通过 |
| `stale` | 输入已变或请求已过期，等待新的自动审查或重新发起手动审查 |
| `blocked` | 检查输入、程序和记录写入错误，修复后重新请求 |

调用器在审查前后核对文件名和字节、Authority、程序及可用的分支标记。
两次核对之间发生又撤回的改动需要编辑器通知。队列和退出码见[调用合同](../.agents/skills/csu-review/references/contract.md#optional-host-for-one-project)。

## 运行记录与清理

CSU Review 为每次审查创建独立的 `.csu/runs/<UTC-run-id>/`。调用器最后写入 `RUN.txt`。
读取记录时先核对文件摘要，跳过缺少该标记的目录和 `.part` 临时文件。

| 文件 | 用途 |
|---|---|
| `RUN.txt` | 核对调用来源、输入、参数和退出码 |
| `CSU-REVIEW.json` | 读取完整终态，包括 `Incomplete`、`Rejected` 和 `Failed` |
| `CSU-STDERR.txt` | 查看非空的错误输出 |
| `CSU-STDOUT.txt` | 排查无法核验的原始输出，不能据此判定通过 |

长期审计使用项目指定的记录系统。清理时只删除选定的运行目录，保留 `.csu/authority` 和源码。
Git 通常忽略运行目录，发布包也不包含这些记录。
