# CSU 文档

第一次使用 CSU，可以从[项目介绍](../README.md)了解它能检查什么，再按任务选择文档。

| 任务 | 文档 | 负责回答 |
|---|---|---|
| 首次审查、接入自动化 | [使用说明](usage.md) | 准备哪些输入，运行什么命令，怎样处理结果 |
| 编写或审查 Python、Rust、C、C++ 源码 | [编码规范](coding_standards.md) | 必须遵守什么，哪些内容由作者另行核验 |
| 理解或调整架构 | [设计原理](design.md) | 为什么采用当前方案，承担了什么取舍 |
| 修改实现、定位行为或调用 Rust 库 | [技术参考](technical.md) | 输入、观察、判断、身份和输出怎样连接 |

规则含义以[编码规范](coding_standards.md)为准。遇到审查结果时，先核对[退出码与完整性](usage.md#读取结果)，
再按报告中的位置和规则标识检查源码。使用 CSU Review 或配套调用器时，原始结果保存在项目的[运行目录](usage.md#运行记录与清理)。

## 源码仓库中的验证资料

GitHub 发布压缩包包含 `bin/`、README、LICENSE、`docs/*.md`，以及 `.agents/` 和 `.claude/` 下的 CSU Review 技能及 Python 调用器。
测试、验收脚本和冻结语料保存在源码仓库的 `tests/`、`verification/` 和 `bench/` 中。

| 需要核对的内容 | 入口 |
|---|---|
| 测试分组、运行入口和共享样例 | [测试指南](https://github.com/HIT-SudoMaker/code-style-unifier/blob/main/tests/README.md) |
| 声明类别、结构排除、受阻条件和专项测试缺口 | [声明覆盖清单](https://github.com/HIT-SudoMaker/code-style-unifier/blob/main/verification/declaration-coverage.md) |
| 本地检查、冻结语料、性能测量与候选验收 | [验证指南](https://github.com/HIT-SudoMaker/code-style-unifier/blob/main/verification/README.md) |
| 冻结项目来源及许可证 | [bench/targets](https://github.com/HIT-SudoMaker/code-style-unifier/blob/main/bench/targets/README.md) |
| Agent 审查和证据处理 | [CSU Review](../.agents/skills/csu-review/SKILL.md) |
| 已授权的源码修复与项目事实登记 | [修复指引](../.agents/skills/csu-review/references/remediation.md) |

验收收据描述所绑定的候选与运行环境；文档中的示例和边界说明不代表当前候选已通过验收或发布。
