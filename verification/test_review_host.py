import concurrent.futures
import contextlib
import copy
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch


REPOSITORY_ROOT = Path(__file__).resolve().parents[1]
HOST_SCRIPT = REPOSITORY_ROOT / ".agents/skills/csu-review/scripts/review.py"
with patch.object(sys, "dont_write_bytecode", True), patch.object(
    sys, "path", [str(HOST_SCRIPT.parent), *sys.path]
):
    import review


def _clean_review(workspace):
    """
    构造单文件工作区的通过结果
    """
    profiles = {key: {"state": "supported", "contract": "source_structure"}
                for key in ("c", "cpp", "rust", "python")}
    return {
        "schema_version": 4, "terminal": "sealed", "disposition": "clean",
        "review": {
            "scope": {
                "kind": "workspace",
                "value": {"root": str(workspace), "files": ["example.py"]},
            },
            "completion": "complete", "blocked_families": 0, "blocked_family_details": [],
            "findings": [],
            "finding_summary": {"total": 0, "hard_violation": 0, "review_required": 0},
            "metrics": {"files_read": 1, "byte_sweeps": 1, "structural_parses": 1},
            "presentation": {"chapters": [{"chapter": "Structure", "profiles": profiles,
                                           "rules": ["source.comment_punctuation"]}]},
            "seal": "a" * 64,
        },
    }


def _raw_projection(workspace):
    """
    生成带缩进和 CRLF 行尾的样例
    """
    return json.dumps(_clean_review(workspace), indent=2).encode() + b"\r\n"


class ReviewHostTestCase(unittest.TestCase):
    """
    核对宿主记录与审查反馈
    """

    def _prepare_project(self) -> None:
        """
        准备临时项目并注册用例清理
        """
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        base = Path(temporary.name).resolve()
        self.project = base / "实际项目"
        self.scope = base / "snapshot with spaces"
        self.scope.mkdir()
        self.source = self.scope / "example.py"
        self.source.write_bytes(b"# example\n")
        self.authority = self.project / ".csu" / "authority" / "authority.json"
        self.authority.parent.mkdir(parents=True)
        self.authority.write_bytes(b'{"schema_version":4}')
        self.executable = base / "csu"
        self.executable.write_bytes(b"sample")
        self.host = review.Host(self.project, self.executable, self.authority.parent, [self.scope])
        self.native_result = subprocess.CompletedProcess([], 0, _raw_projection(self.scope), b"")
        self.review_count = 0

    def _native_call(self, arguments, **options):
        """
        模拟原生程序的版本与审查输出
        """
        if arguments[1] == "--version":
            return subprocess.CompletedProcess(arguments, 0, b"csu 3.0.1\n", b"")
        self.review_count += 1
        return self.native_result

    def _run_host(self, events=None, native=None):
        """
        收集会话退出码与逐次反馈
        """
        output = io.StringIO()
        with patch.object(review.subprocess, "run", side_effect=native or self._native_call):
            with contextlib.redirect_stdout(output):
                host_exit_code = self.host.run(events)
        return host_exit_code, [json.loads(line) for line in output.getvalue().splitlines()]

    def test_host_scripts_match(self) -> None:
        """
        逐字节比对宿主脚本镜像

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 镜像字节不一致
        """
        self.assertEqual(
            HOST_SCRIPT.read_bytes(),
            (REPOSITORY_ROOT / ".claude/skills/csu-review/scripts/review.py").read_bytes(),
        )

    def test_capture_preserves_bytes_and_provenance(self) -> None:
        """
        核对原始输出与调用记录

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 归档目录、输出字节或调用来源不符
        """
        self._prepare_project()
        self.native_result.stderr = b"diagnostic\xff\r\n"
        host_exit_code, (result,) = self._run_host()
        self.assertEqual((host_exit_code, result["state"], self.review_count), (0, "current", 1))
        directory = Path(result["directory"])
        self.assertEqual(directory.parent, self.project / ".csu/runs")
        self.assertFalse((self.scope / ".csu").exists())
        self.assertEqual((directory / "CSU-REVIEW.json").read_bytes(), self.native_result.stdout)
        self.assertEqual((directory / "CSU-STDERR.txt").read_bytes(), self.native_result.stderr)
        lines = (directory / "RUN.txt").read_text(encoding="utf-8").splitlines()
        self.assertEqual(lines[:8], [
            str(review.SKILL), str(self.executable), "csu 3.0.1", review._digest(self.executable),
            str(self.project), str(self.scope), str(self.authority), review._digest(self.authority),
        ])
        self.assertEqual(lines[9], "0")
        record = json.loads(lines[10])
        self.assertEqual(record["argv"][2:], [
            "--authority", str(self.authority.parent),
            "--workspace", str(self.scope), "--format", "json",
        ])
        for name, expected in record["sha256"].items():
            self.assertEqual(review._digest(directory / name), expected)

    def test_capture_preserves_errors_and_blocked_results(self) -> None:
        """
        核对拒绝、失败与不完整终态

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 退出码为 2 的有效终态未原样保存
        """
        self._prepare_project()
        incomplete = _clean_review(self.scope)
        incomplete["disposition"] = "incomplete"
        incomplete["review"].update(
            completion="incomplete",
            blocked_families=1,
            blocked_family_details=[
                {"file": "example.py", "family": "identifier", "reason": "unknown owner"},
            ],
        )
        capture_failure = copy.deepcopy(incomplete)
        capture_failure["review"].update(
            blocked_families=6,
            blocked_family_details=[
                {"file": "example.py", "family": family, "reason": "read failed"}
                for family in ("capture", "physical_lines", "structure", "identifier",
                               "documentation", "dependency_declaration")
            ],
            metrics={"files_read": 0, "byte_sweeps": 0, "structural_parses": 0},
        )
        errors = [
            {"schema_version": 4, "terminal": kind, "disposition": kind,
             "error": {"code": "error", "message": "reason"}}
            for kind in ("rejected", "failed")
        ]
        for terminal in [*errors, incomplete, capture_failure]:
            raw = json.dumps(terminal).encode()
            self.native_result = subprocess.CompletedProcess([], 2, raw, b"")
            host_exit_code, (result,) = self._run_host()
            self.assertEqual((host_exit_code, result["disposition"]), (2, terminal["disposition"]))
            directory = Path(result["directory"])
            self.assertEqual((directory / "CSU-REVIEW.json").read_bytes(), raw)
            self.assertFalse((directory / "CSU-STDERR.txt").exists())

    def test_invalid_output_preserves_raw_bytes(self) -> None:
        """
        核对无效输出的原始字节

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 无效输出被接纳、改写或触发重试
        """
        self._prepare_project()
        raw = self.native_result.stdout
        invalid_cases = [
            (raw[:32], 0), (raw, 2), (b"", 2), (b"\xff", 0),
            (raw.replace(b'"total": 0', b'"total": 0, "total": 0'), 0),
        ]
        for field, value in [
            ("seal", ""), ("completion", "incomplete"), ("blocked_families", 1),
            ("metrics", {}), ("findings", [{}]), ("presentation", None),
            ("metrics", {"files_read": 1, "byte_sweeps": 1, "structural_parses": 0}),
            ("finding_summary", {"total": 0, "hard_violation": False, "review_required": 0}),
        ]:
            data = _clean_review(self.scope)
            data["review"][field] = value
            invalid_cases.append((json.dumps(data).encode(), 0))
        detail = {"file": "example.py", "family": "identifier", "reason": "unknown owner"}
        for details in [
            [detail, detail], [dict(detail, file="missing.py")],
            [dict(detail, family="physical_lines")], [dict(detail, family="structure")],
        ]:
            data = _clean_review(self.scope)
            data["disposition"] = "incomplete"
            data["review"].update(
                completion="incomplete", blocked_families=len(details), blocked_family_details=details,
            )
            invalid_cases.append((json.dumps(data).encode(), 2))
        for raw, exit_code in invalid_cases:
            self.native_result = subprocess.CompletedProcess([], exit_code, raw, b"failure")
            host_exit_code, (result,) = self._run_host()
            self.assertEqual((host_exit_code, result["state"]), (2, "blocked"))
            directory = Path(result["directory"])
            self.assertFalse((directory / "CSU-REVIEW.json").exists())
            self.assertEqual((directory / "CSU-STDOUT.txt").read_bytes(), raw)
            self.assertEqual((directory / "CSU-STDERR.txt").read_bytes(), b"failure")
        self.assertEqual(self.review_count, len(invalid_cases))

    def test_write_failure_blocks_run_marker(self) -> None:
        """
        检查写入中断后的残留文件

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 短写或刷新失败后误报完成、丢失证据或重试
        """
        self._prepare_project()
        original = Path.open

        def open_with_short_write(path, mode="r", *arguments, **options):
            """
            模拟暂存文件短写
            """
            stream = original(path, mode, *arguments, **options)
            if mode == "xb":
                write = stream.write
                stream.write = lambda data: write(data[:10])
            return stream

        with patch.object(Path, "open", open_with_short_write):
            host_exit_code, (result,) = self._run_host()
        directory = Path(result["directory"])
        self.assertEqual((host_exit_code, result["state"]), (2, "blocked"))
        self.assertEqual(
            (directory / "CSU-REVIEW.json.part").read_bytes(), self.native_result.stdout[:10]
        )
        self.assertFalse((directory / "RUN.txt").exists())
        # 仅让完成标记的刷新失败
        with patch.object(os, "fsync", side_effect=[None, OSError("flush failed")]):
            host_exit_code, (result,) = self._run_host()
        directory = Path(result["directory"])
        self.assertEqual((host_exit_code, result["state"], self.review_count), (2, "blocked", 2))
        self.assertEqual((directory / "CSU-REVIEW.json").read_bytes(), self.native_result.stdout)
        self.assertFalse((directory / "RUN.txt").exists())

    def test_parallel_runs_use_distinct_paths(self) -> None:
        """
        检查并发审查的目录隔离

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 运行记录相互覆盖或缺失
        """
        self._prepare_project()

        def capture(number):
            """
            获取指定代次的运行目录
            """
            result = {}
            request = review.Request(self.scope, number, True, review.perf_counter())
            self.host._capture(request, result)
            return Path(result["directory"])

        with patch.object(review.subprocess, "run", side_effect=self._native_call):
            with concurrent.futures.ThreadPoolExecutor(2) as pool:
                paths = list(pool.map(capture, [1, 2]))
        self.assertEqual(len(set(paths)), 2)
        self.assertTrue(all((directory / "RUN.txt").is_file() for directory in paths))

    def test_pending_changes_share_one_review(self) -> None:
        """
        核对连续保存后的审查代次

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 交付过期结论或创建多余记录
        """
        self._prepare_project()

        def submit_changes(arguments, **options):
            """
            模拟首轮审查期间的连续保存
            """
            native_result = self._native_call(arguments, **options)
            if arguments[1] == "review" and self.review_count == 1:
                for path in [self.source, self.source, self.authority]:
                    self.host._submit({"path": str(path)})
                self.host._submit({"path": ".csu/runs/example/temporary.py"})
            return native_result

        host_exit_code, results = self._run_host([b'{"event":"auto"}'], submit_changes)
        self.assertEqual((host_exit_code, self.review_count), (0, 2))
        self.assertEqual([(item["generation"], item["state"]) for item in results],
                         [(1, "stale"), (4, "current")])
        self.assertNotIn("disposition", results[0])
        self.assertEqual(len(list(self.host.runs.iterdir())), 2)

    def test_changed_inputs_require_new_review(self) -> None:
        """
        检查输入变化触发的自动复审

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 沿用旧结果或漏掉自动复审
        """
        self._prepare_project()
        head = self.project / ".git/HEAD"
        head.parent.mkdir()
        head.write_bytes(b"ref: refs/heads/start")
        original_timestamp = self.source.stat().st_mtime_ns

        def change_input(arguments, **options):
            """
            逐轮替换一项审查输入
            """
            native_result = copy.copy(self._native_call(arguments, **options))
            if arguments[1] == "review":
                if self.review_count == 1:
                    self.source.write_bytes(b"# changed\n")
                    # 保持时间戳不变，单独测试内容变化
                    os.utime(self.source, ns=(original_timestamp, original_timestamp))
                elif self.review_count == 2:
                    self.authority.write_bytes(b'{"schema_version": 4}')
                elif self.review_count == 3:
                    head.write_bytes(b"ref: refs/heads/next")
                elif self.review_count == 4:
                    self.source.rename(self.scope / "renamed.py")
                else:
                    native_result.stdout = native_result.stdout.replace(
                        b"example.py", b"renamed.py"
                    )
            return native_result

        host_exit_code, results = self._run_host([b'{"event":"auto"}'], change_input)
        self.assertEqual((host_exit_code, self.review_count), (0, 5))
        self.assertEqual([item["state"] for item in results], ["stale"] * 4 + ["current"])

    def test_cancel_preserves_each_manual_request(self) -> None:
        """
        核对撤销后的手动审查次数

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 手动请求被合并或撤销未生效
        """
        self._prepare_project()
        self.host._submit({"event": "auto"})
        self.host._submit({"event": "cancel"})
        self.host._submit({"event": "manual"})
        self.host._submit({"event": "manual"})
        host_exit_code, results = self._run_host([])
        self.assertEqual(host_exit_code, 0)
        self.assertEqual([item["generation"] for item in results], [3, 4])
        self.assertTrue(all(item["manual"] for item in results))

    def test_manual_excludes_pending_auto_review(self) -> None:
        """
        检查手动请求的去重范围

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 重复扫描范围或遗漏手动请求
        """
        self._prepare_project()
        for kind in ["auto", "manual", "manual"]:
            self.host._submit({"event": kind})
        host_exit_code, results = self._run_host([])
        self.assertEqual((host_exit_code, self.review_count), (0, 2))
        self.assertEqual([item["generation"] for item in results], [2, 3])
        self.assertTrue(all(item["manual"] for item in results))

    def test_cancel_before_marker_publish(self) -> None:
        """
        核对写入完成标记时的撤销状态

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 归档或反馈仍采信已撤销的结果
        """
        self._prepare_project()
        original = os.fsync

        def cancel_on_marker(file):
            """
            撤销正在归档的请求
            """
            original(file)
            if calls.call_count == 2:
                self.host._submit({"event": "cancel"})

        with patch.object(os, "fsync", side_effect=cancel_on_marker) as calls:
            host_exit_code, (result,) = self._run_host([b'{"event":"auto"}'])
        self.assertEqual((host_exit_code, result["state"], self.review_count), (2, "stale", 1))
        marker = Path(result["directory"]) / "RUN.txt"
        record = json.loads(marker.read_text(encoding="utf-8").splitlines()[-1])
        self.assertEqual(record["state"], result["state"])

    def test_cancel_excludes_late_result(self) -> None:
        """
        核对撤销后到达的审查结果

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 已撤销的结果仍生效或原始证据丢失
        """
        self._prepare_project()

        def cancel_review(arguments, **options):
            """
            撤销正在执行的审查请求
            """
            if arguments[1] == "review":
                self.host._submit({"event": "cancel"})
            return self._native_call(arguments, **options)

        host_exit_code, (result,) = self._run_host([b'{"event":"auto"}'], cancel_review)
        self.assertEqual((host_exit_code, result["state"], self.review_count), (2, "stale", 1))
        self.assertNotIn("disposition", result)
        self.assertTrue((Path(result["directory"]) / "CSU-REVIEW.json").is_file())

    def test_cancel_after_result_blocks_clean_exit(self) -> None:
        """
        核对交付后撤销的会话退出码

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 撤销后沿用通过状态，未返回 2
        """
        self._prepare_project()
        result_delivered = threading.Event()
        original = print

        def observe(*arguments, **options):
            """
            通知发送方首轮反馈已交付
            """
            original(*arguments, **options)
            result_delivered.set()

        def events():
            """
            等待首轮反馈后撤销请求
            """
            yield b'{"event":"auto"}'
            if not result_delivered.wait(5):
                raise ValueError("missing first feedback")
            yield b'{"event":"cancel"}'

        with patch.object(review, "print", observe, create=True):
            host_exit_code, (result,) = self._run_host(events())
        self.assertEqual(
            (result["state"], result["disposition"], self.review_count), ("current", "clean", 1)
        )
        self.assertEqual(host_exit_code, 2)

    def test_wrong_file_list_blocks_without_retry(self) -> None:
        """
        检查文件清单冲突的处理结果

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 错误清单被接纳、原始输出丢失或触发重试
        """
        self._prepare_project()
        self.native_result.stdout = self.native_result.stdout.replace(b"example.py", b"missing.py")
        host_exit_code, (result,) = self._run_host([b'{"event":"auto"}'])
        self.assertEqual((host_exit_code, result["state"], self.review_count), (2, "blocked", 1))
        self.assertNotIn("disposition", result)
        directory = Path(result["directory"])
        self.assertEqual((directory / "CSU-STDOUT.txt").read_bytes(), self.native_result.stdout)

    def test_cancel_keeps_other_scope_current(self) -> None:
        """
        核对单个范围撤销后的会话状态

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 撤销影响其他范围、误触发审查或会话误报通过
        """
        self._prepare_project()
        other = self.project / "tests"
        other.mkdir()
        self.host = review.Host(
            self.project, self.executable, self.authority.parent, [self.scope, other]
        )
        self.host._submit({"path": str(self.source)})
        self.host._submit({"path": "tests/changed.py"})
        self.host._submit({"path": ".csu/runs/timestamp/CSU-REVIEW.json"})
        self.host._submit({"event": "cancel", "workspace": "tests"})
        host_exit_code, (result,) = self._run_host([])
        self.assertEqual((result["generation"], result["workspace"]), (1, str(self.scope)))
        self.assertEqual(
            (host_exit_code, result["disposition"], self.review_count), (2, "clean", 1)
        )

    def test_missing_authority_blocks_review(self) -> None:
        """
        检查项目事实缺失时的启动限制

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 缺少项目事实时仍启动审查或创建记录
        """
        self._prepare_project()
        self.authority.unlink()
        host_exit_code, (result,) = self._run_host()
        self.assertEqual((host_exit_code, result["state"], self.review_count), (2, "blocked", 0))
        self.assertFalse(self.host.runs.exists())

    @unittest.skipUnless(os.getenv("CSU_EXECUTABLE"), "set CSU_EXECUTABLE to test a built CLI")
    def test_cli_exit_requires_complete_coverage(self) -> None:
        """
        核对原生程序的多范围审查结果

        Args:
            无
        Returns:
            无
        Raises:
            AssertionError: 汇总退出码、请求代次或拒绝终态不符
        """
        self._prepare_project()
        other = self.project / "clean"
        other.mkdir()
        executable = str(Path(os.environ["CSU_EXECUTABLE"]).resolve())

        def run_cli(*arguments, events=b""):
            """
            从快照目录启动宿主进程
            """
            return subprocess.run([
                sys.executable, "-B", str(HOST_SCRIPT), "--project-root", str(self.project),
                "--executable", executable, "--workspace", str(self.scope), *arguments,
            ], input=events, capture_output=True, cwd=self.scope, timeout=30)

        for source, expected, disposition in [
            (b"# example. (x)\n", 1, "findings"), (b"\xff", 2, "incomplete"), (b"", 0, "clean"),
        ]:
            self.source.write_bytes(source)
            process = run_cli("--workspace", "clean")
            self.assertEqual(process.returncode, expected, (process.stdout, process.stderr))
            first, second = [json.loads(line) for line in process.stdout.splitlines()]
            self.assertEqual((first["disposition"], second["disposition"]), (disposition, "clean"))

        process = run_cli("--workspace", "absent")
        first, second = [json.loads(line) for line in process.stdout.splitlines()]
        self.assertEqual(
            (process.returncode, first["disposition"], second["state"]), (2, "clean", "blocked")
        )
        self.assertNotIn("directory", second)

        process = run_cli(
            "--events", events=b'{"path":".csu/runs/old/result.py"}\n{"event":"auto"}\n'
        )
        self.assertEqual((process.returncode, json.loads(process.stdout)["generation"]), (0, 1))
        self.authority.write_bytes(b'{"schema_version":3}')
        process = run_cli("--events", events=b'{"path":".csu/authority/authority.json"}\n')
        rejected = json.loads(process.stdout)
        self.assertEqual((process.returncode, rejected["disposition"]), (2, "rejected"))
        evidence = (Path(rejected["directory"]) / "CSU-REVIEW.json").read_bytes()
        self.assertEqual(json.loads(evidence)["terminal"], "rejected")


if __name__ == "__main__":
    unittest.main()
