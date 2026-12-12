import argparse
from collections import Counter
from dataclasses import dataclass
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import threading
from time import perf_counter
from typing import NamedTuple, Optional


DESCRIPTION = "Capture CSU reviews for one project, optionally consuming editor events."
SOURCE_SUFFIXES = {".py", ".rs", ".c", ".h", ".cc", ".cpp", ".cxx", ".hh", ".hpp", ".hxx"}
STRUCTURE_FAMILIES = {"structure", "identifier", "documentation", "dependency_declaration"}
FAMILIES = STRUCTURE_FAMILIES | {"capture", "physical_lines"}
SKILL = Path(__file__).resolve().parents[1] / "SKILL.md"


def _require(condition, message):
    """
    报告未满足的校验条件
    """
    if not condition:
        raise ValueError(message)


def _unique_object(entries):
    """
    拒绝含重复键的 JSON 对象
    """
    result = dict(entries)
    _require(len(result) == len(entries), "duplicate JSON key")
    return result


def _text(value):
    """
    检查非空文本字段
    """
    return isinstance(value, str) and bool(value)


def _count(value):
    """
    检查非负整数计数
    """
    return type(value) is int and value >= 0


def _validate(raw, exit_code, workspace):
    """
    核对工作区终态与退出码
    """
    data = json.loads(raw.decode("utf-8"), object_pairs_hook=_unique_object)
    _require(type(data["schema_version"]) is int and data["schema_version"] == 4,
            "expected schema 4")
    terminal = data["terminal"]
    disposition = data["disposition"]
    if terminal in ("failed", "rejected"):
        error = data["error"]
        _require("review" not in data and disposition == terminal and exit_code == 2
                and _text(error["code"]) and _text(error["message"]), "invalid error terminal")
        return disposition, None

    _require(terminal == "sealed" and "error" not in data, "invalid terminal")
    review = data["review"]
    _require(re.fullmatch("[0-9a-f]{64}", review["seal"]), "invalid Seal")
    scope = review["scope"]
    root = scope["value"]["root"]
    _require(_text(root), "missing scope root")
    if os.name == "nt":
        root = ("//" + root[8:]) if root.startswith("//?/UNC/") else root.removeprefix("//?/")
    _require(scope["kind"] == "workspace" and Path(root) == workspace, "wrong workspace")
    files = scope["value"]["files"]
    _require(isinstance(files, list) and all(map(_text, files)) and files == sorted(set(files)),
            "invalid scope files")
    paths = set(files)
    rules = _presentation_rules(review["presentation"]["chapters"])
    _validate_findings(review, paths, rules)
    _validate_coverage(review, paths)
    blocked = review["blocked_families"]
    findings = bool(review["findings"])
    expected = "incomplete" if blocked else "findings" if findings else "clean"
    _require(review["completion"] == ("incomplete" if blocked else "complete")
            and disposition == expected and exit_code == (2 if blocked else int(findings)),
            "terminal, completion or exit code mismatch")
    return disposition, files


def _presentation_rules(chapters):
    """
    核对章节与规则归属
    """
    _require(isinstance(chapters, list) and chapters, "missing chapters")
    rules = set()
    for chapter in chapters:
        entries = chapter["rules"]
        _require(_text(chapter["chapter"]) and isinstance(entries, list) and entries
                and all(map(_text, entries)) and not rules.intersection(entries)
                and len(set(entries)) == len(entries), "invalid presentation rules")
        rules.update(entries)
        for language in ("rust", "python", "c", "cpp"):
            profile = chapter["profiles"][language]
            _require(profile["state"] == "supported" and _text(profile["contract"]), "invalid profile")
    return rules


def _validate_findings(review, paths, rules):
    """
    核对问题明细与等级计数
    """
    grades = Counter()
    findings = review["findings"]
    _require(isinstance(findings, list), "invalid findings")
    for finding in findings:
        grade = finding["grade"]
        _require(finding["path"] in paths and finding["rule"] in rules
                and all(_text(finding[key]) for key in ("subject", "observation", "message"))
                and all(_count(finding[key]) and finding[key] > 0 for key in ("line", "column"))
                and ((grade == "hard_violation" and finding["question"] is None)
                     or (grade == "review_required" and _text(finding["question"]))),
                "invalid finding")
        grades[grade] += 1
    summary = review["finding_summary"]
    _require(all(_count(summary[key]) for key in ("total", "hard_violation", "review_required"))
            and summary["total"] == len(findings)
            and all(summary[key] == grades[key] for key in ("hard_violation", "review_required")),
            "finding count mismatch")


def _validate_coverage(review, paths):
    """
    核对受阻记录与工作量
    """
    details = review["blocked_family_details"]
    blocked = review["blocked_families"]
    _require(_count(blocked) and isinstance(details, list) and blocked == len(details),
            "blocked count mismatch")
    by_file = {}
    for detail in details:
        path, family = detail["file"], detail["family"]
        _require(path in paths and family in FAMILIES and _text(detail["reason"]),
                "invalid blocked family")
        families = by_file.setdefault(path, set())
        _require(family not in families, "duplicate blocked family")
        families.add(family)
    read = observed = len(paths)
    for families in by_file.values():
        if "capture" in families or "physical_lines" in families:
            _require(families == FAMILIES, "inconsistent capture coverage")
            read -= 1
            observed -= 1
        elif "structure" in families:
            _require(families == STRUCTURE_FAMILIES, "inconsistent structure coverage")
            observed -= 1
    metrics = review["metrics"]
    # 区分解析前的编码错误与解析后的语法错误
    _require(all(_count(metrics[key]) for key in ("files_read", "byte_sweeps", "structural_parses"))
            and metrics["files_read"] == metrics["byte_sweeps"] == read
            and observed <= metrics["structural_parses"] <= read, "inconsistent metrics")


def _digest(path):
    """
    计算文件内容的 SHA-256 摘要
    """
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(64 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def _snapshot(workspace):
    """
    按相对路径汇总源码摘要
    """
    files = {}
    pending = [(workspace, "")]
    while pending:
        directory, prefix = pending.pop()
        with os.scandir(directory) as entries:
            for entry in entries:
                relative = prefix + entry.name.replace("\\", "/")
                if entry.is_dir(follow_symlinks=False):
                    pending.append((entry.path, relative + "/"))
                    continue
                if Path(entry.name).suffix not in SOURCE_SUFFIXES or not entry.is_file(follow_symlinks=False):
                    continue
                try:
                    files[relative] = _digest(Path(entry.path))
                except OSError:
                    files[relative] = None
    return files


def _stage(path, content):
    """
    写入并核验暂存文件
    """
    temporary = path.with_suffix(path.suffix + ".part")
    with temporary.open("xb") as stream:
        if stream.write(content) != len(content):
            raise OSError("short write")
        stream.flush()
        os.fsync(stream.fileno())
    digest = hashlib.sha256(content).hexdigest()
    if _digest(temporary) != digest:
        raise OSError("staged content differs from captured bytes")
    return temporary, digest


def _publish(path, content):
    """
    发布已核验的输出文件
    """
    temporary, digest = _stage(path, content)
    temporary.replace(path)
    return digest


def _publish_output(directory, process, workspace, result):
    """
    校验终态并保存原始输出
    """
    result["exit_code"] = process.returncode
    try:
        disposition, files = _validate(process.stdout, process.returncode, workspace)
        output = "CSU-REVIEW.json"
    except (KeyError, TypeError, ValueError, RecursionError) as error:
        disposition, files = None, None
        result["error"] = f"capture blocked: {error}"
        output = "CSU-STDOUT.txt"
    streams = {output: process.stdout}
    if process.stderr:
        streams["CSU-STDERR.txt"] = process.stderr
    hashes = {}
    failures = []
    # 单个流写入失败后仍保存另一份证据
    for name, content in streams.items():
        try:
            hashes[name] = _publish(directory / name, content)
        except OSError as error:
            failures.append(f"{name}: {error}")
    if failures:
        raise OSError(", ".join(failures))
    return disposition, files, hashes


@dataclass(frozen=True)
class Request:
    """
    记录单个范围的审查请求
    """
    workspace: Path
    generation: int
    manual: bool
    received: float


class Inputs(NamedTuple):
    """
    汇集本轮审查的输入摘要
    """
    authority: str
    executable: str
    branch: Optional[str]
    files: dict


class Host:
    """
    调度单个项目的审查请求
    """

    def __init__(self, project, executable, authority, workspaces) -> None:
        """
        绑定项目与审查范围

        Args:
            project:    项目根，运行记录写入其下的 `.csu/runs`
            executable: 程序路径，相对于当前工作目录
            authority:  项目事实目录，相对于项目根
            workspaces: 审查目录列表，支持项目相对路径和绝对路径
        Returns:
            无
        Raises:
            OSError: 项目根不存在或路径解析失败
        """
        self.project = project.resolve(strict=True)
        self.executable = executable.resolve()
        self.authority = (self.project / authority).resolve() / "authority.json"
        self.workspaces = [(self.project / root).resolve() for root in workspaces]
        self.runs = self.project / ".csu" / "runs"
        self.ready = threading.Condition()
        self.pending = {}
        self.latest = Counter()
        self.invalidated = Counter()
        self.finished = False
        self.error = None

    def _submit(self, event):
        """
        合并待执行的自动请求
        """
        _require(isinstance(event, dict), "event must be an object")
        kind = event.get("event", "change")
        targets = self.workspaces
        if kind == "change":
            path = (self.project / event["path"]).resolve()
            if path == self.runs or self.runs in path.parents:
                return
            if path not in (self.authority, self.project / ".git" / "HEAD"):
                if path.suffix not in SOURCE_SUFFIXES:
                    return
                targets = [root for root in targets if root in path.parents]
        else:
            _require(kind in ("auto", "manual", "cancel"), "unknown event")
            if "workspace" in event:
                target = (self.project / event["workspace"]).resolve()
                _require(target in targets, "workspace not configured")
                targets = [target]
        with self.ready:
            for root in targets:
                self.latest[root] += 1
                request = Request(root, self.latest[root], kind == "manual", perf_counter())
                self.pending.pop(root, None)
                # 用代次区分同一范围的手动请求
                if request.manual:
                    self.pending[(root, request.generation)] = request
                    continue
                self.invalidated[root] = request.generation
                if kind != "cancel":
                    self.pending[root] = request
            self.ready.notify()

    def _receive(self, events):
        """
        逐行接收审查事件
        """
        try:
            for line in events:
                self._submit(json.loads(line, object_pairs_hook=_unique_object))
        except (OSError, ValueError, TypeError, KeyError, RecursionError) as error:
            with self.ready:
                self.error = str(error)
        finally:
            with self.ready:
                self.finished = True
                self.ready.notify()

    def _identity(self, workspace):
        """
        采集当前审查输入的摘要
        """
        head = self.project / ".git" / "HEAD"
        return Inputs(_digest(self.authority), _digest(self.executable),
                      _digest(head) if head.is_file() else None, _snapshot(workspace))

    def _capture(self, request, result):
        """
        保存单次审查的原始证据
        """
        start = perf_counter()
        root = request.workspace
        _require(root.is_dir(), f"missing workspace {root}")
        _require(self.runs.resolve() == self.runs, "redirected run directory")
        before = self._identity(root)
        executable = str(self.executable)
        version = subprocess.run([executable, "--version"], capture_output=True,
                                 stdin=subprocess.DEVNULL, check=True).stdout.decode("utf-8").strip()
        _require(version and len(version.splitlines()) == 1, "missing executable version")
        arguments = [executable, "review", "--authority", str(self.authority.parent),
                     "--workspace", str(root), "--format", "json"]
        prefix = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S%fZ-")
        self.runs.mkdir(parents=True, exist_ok=True)
        directory = Path(tempfile.mkdtemp(prefix=prefix, dir=self.runs))
        result["directory"] = str(directory)
        review_start = perf_counter()
        process = subprocess.run(arguments, capture_output=True, stdin=subprocess.DEVNULL)
        review_end = perf_counter()
        disposition, files, hashes = _publish_output(directory, process, root, result)
        output_end = perf_counter()
        try:
            changed = self._identity(root) != before
        except OSError as error:
            changed = True
            result["error"] = f"input verification failed: {error}"
        if "error" not in result and files is not None:
            # 仅对稳定输入要求两份清单一致
            if not changed and files != sorted(before.files):
                result["error"] = "captured file list differs from stable workspace"
                (directory / "CSU-REVIEW.json").rename(directory / "CSU-STDOUT.txt")
                hashes["CSU-STDOUT.txt"] = hashes.pop("CSU-REVIEW.json")
            if disposition == "clean" and None in before.files.values():
                result["error"] = "could not verify source bytes"

        provenance = [str(SKILL), executable, version, before.executable, str(self.project), str(root),
                      str(self.authority), before.authority, subprocess.list2cmdline(arguments),
                      str(process.returncode)]
        times = [request.received, start, review_start, review_end, output_end, perf_counter()]
        stages = ("queued", "prepare", "review", "archive", "verify")
        durations = {name: round((end - stage_start) * 1000, 3)
                     for name, stage_start, end in zip(stages, times, times[1:])}
        identity = hashlib.sha256(json.dumps(before, sort_keys=True).encode()).hexdigest()
        with self.ready:
            superseded = self._superseded(request)
        state = "blocked" if "error" in result else "stale" if changed or superseded else "current"
        record = dict(result, state=state, argv=arguments, sha256=hashes, inputs_sha256=identity,
                      duration_ms=durations)
        state = self._publish_marker(directory / "RUN.txt", request, provenance, record)
        result["state"] = state
        if state == "current":
            result["disposition"] = disposition
        with self.ready:
            if state == "stale" and not request.manual and not self._superseded(request):
                self._submit({"event": "auto", "workspace": str(root)})

    def _publish_marker(self, path, request, provenance, record):
        """
        核对请求代次并发布完成标记
        """
        while True:
            marker = "\n".join([*provenance, json.dumps(record), ""]).encode("utf-8")
            temporary = _stage(path, marker)[0]
            with self.ready:
                if record["state"] != "current" or not self._superseded(request):
                    temporary.replace(path)
                    return record["state"]
            # 只重写过期标记，保留原始输出
            temporary.unlink()
            record["state"] = "stale"

    def _superseded(self, request):
        """
        判定审查请求的时效
        """
        generations = self.invalidated if request.manual else self.latest
        return self.error is not None or request.generation < generations[request.workspace]

    def run(self, events=None) -> int:
        """
        交付审查反馈并汇总退出码

        Args:
            events: 逐行 JSON 事件流，省略时逐个审查所有范围
        Returns:
            int: 全部通过为 0，完整且有发现为 1，其余为 2
        Raises:
            OSError: 写出反馈或错误信息失败
        """
        if events is None:
            self._submit({"event": "manual"})
            self.finished = True
        else:
            threading.Thread(target=self._receive, args=(events,), daemon=True).start()
        status = 0
        delivered = {}
        latest = {}
        while True:
            with self.ready:
                self.ready.wait_for(lambda: self.finished or self.pending)
                if not self.pending:
                    break
                request = self.pending.pop(next(iter(self.pending)))
            result = dict(workspace=str(request.workspace), generation=request.generation,
                          manual=request.manual, state="blocked")
            try:
                self._capture(request, result)
            except (OSError, ValueError, subprocess.SubprocessError) as error:
                result["error"] = str(error)
            with self.ready:
                # 交付前排除归档期间过期的结果
                if result["state"] == "current" and self._superseded(request):
                    result["state"] = "stale"
                    result.pop("disposition")
                print(json.dumps(result), flush=True)
                delivered[request.workspace] = request.generation
                code = result["exit_code"] if result["state"] == "current" else 2
                if request.manual or result["state"] == "blocked":
                    status = max(status, code)
                    latest.pop(request.workspace, None)
                else:
                    latest[request.workspace] = code
        if self.error is not None:
            print(f"invalid event stream: {self.error}", file=sys.stderr)
            return 2
        # 撤销推进代次，阻止沿用已交付的结果
        if not delivered or delivered != self.latest:
            return 2
        return max([status, *latest.values()])


def _main():
    """
    启动单次或连续审查
    """
    parser = argparse.ArgumentParser(description=DESCRIPTION)
    parser.add_argument("--project-root", required=True, type=Path)
    parser.add_argument("--workspace", required=True, type=Path, action="append")
    parser.add_argument("--authority", type=Path, default=Path(".csu/authority"))
    parser.add_argument("--executable", type=Path)
    parser.add_argument("--events", action="store_true", help="consume UTF-8 JSON Lines on stdin")
    options = parser.parse_args()
    executable = options.executable or shutil.which("csu")
    if not executable:
        parser.error("provide --executable or put csu on PATH")
    try:
        host = Host(options.project_root, Path(executable), options.authority, options.workspace)
        return host.run(sys.stdin.buffer if options.events else None)
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    sys.exit(_main())
