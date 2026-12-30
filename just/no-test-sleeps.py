"""Refuse a sleep in the test code of core, the Claude Code bridge and the keeper, printing each as file, line and line text, then their count, on standard error."""
import bisect
import itertools
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Dict, Iterable, List, NamedTuple, Optional, Sequence, Set, Tuple

REPOSITORY_ROOT = Path(__file__).resolve().parent.parent
SCANNED_ROOTS = ('core', 'bridges/claude', 'bridges/keeper')
TEST_DIRECTORY_NAME = 'tests'
RUST_SUFFIX = '.rs'
MOD_FILE_NAME = 'mod.rs'
MOD_RS_FILE_NAMES = (MOD_FILE_NAME, 'lib.rs', 'main.rs')
SLEEP_FUNCTION_NAMES = ('sleep_until', 'sleep_ms', 'sleep')
SHELL_SLEEP_PROGRAM = 'sleep'
LEXEME_PATTERN = re.compile(r'''
    (?P<line_comment>//[^\n]*)
  | (?P<block_comment>/\*)
  | (?P<raw_string>(?<![\w])[bc]?r(?P<hashes>\#*)"(?P<raw_body>.*?)"(?P=hashes))
  | (?P<string>(?:(?<![\w])[bc])?"(?P<body>(?:\\.|[^"\\])*)")
  | (?P<character>(?:(?<![\w])b)?'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]{1,6}\}|.)|[^\\'\n])')
''', re.VERBOSE | re.DOTALL)
BLOCK_COMMENT_DELIMITER_PATTERN = re.compile(r'/\*|\*/')
BLANKED_CHARACTER_PATTERN = re.compile(r'[^\n]')
BRACKET_PATTERN = re.compile(r'[(\[{]|[)\]}]')
OPENING_BRACKETS = '([{'
GROUP_OPENERS = '(['
GROUP_CLOSERS = ')]'
ITEM_TERMINATOR = ';'
BODY_OPENER = '{'
BODY_CLOSER = '}'
BLOCK_COMMENT_OPENER = '/*'
ITEM_DELIMITER_PATTERN = re.compile(r'[(\[{;]|[)\]}]')
CLOSING_BRACKETS = ')]}'
MATCH_ARM_ARROW = '=>'
STATEMENT_DELIMITER_PATTERN = re.compile(r'[(\[{]|[)\]}]|;|,|=>')
ITEM_QUALIFIERS = r'(?:pub\b\s*(?:\([^()]*\)\s*)?)?(?:(?:default|unsafe|async|const|extern)\b\s*)*'
ITEM_START_PATTERN = re.compile(rf'\s*{ITEM_QUALIFIERS}(?P<keyword>fn|mod|struct|enum|union|trait|impl|extern|macro_rules|type|static|const|use|crate)\b')
BODY_ITEM_KEYWORDS = ('fn', 'mod', 'struct', 'enum', 'union', 'trait', 'impl', 'extern', 'macro_rules')
BRACED_MACRO_PATTERN = re.compile(r'\s*(?:\w+\s*::\s*)*\w+\s*!\s*(?:\w+\s*)?\{')
BLOCK_EXPRESSION_PATTERN = re.compile(r"\s*(?:'\w+\s*:\s*)?(?:(?:if|match|loop|while|for)\b|unsafe\s*\{|\{)")
PATTERN_CONTINUATION_PATTERN = re.compile(r'\s*(?:=(?![=>])|in\b)')
ELSE_PATTERN = re.compile(r'\s*else\b')
EXPRESSION_CONTINUATION_PATTERN = re.compile(r'\s*[.?]')
FIELD_START_PATTERN = re.compile(r'\s*(?:pub\b\s*(?:\([^()]*\)\s*)?)?\w+\s*(?::(?!:)|,)')
ATTRIBUTE_START_PATTERN = re.compile(r'#\s*(?P<inner>!?)\s*\[')
TEST_FUNCTION_ATTRIBUTE_PATTERN = re.compile(r'\s*(?:\w+\s*::\s*)*test\s*(?:\(.*\))?\s*', re.DOTALL)
CONFIGURATION_ATTRIBUTE_PATTERN = re.compile(r'\s*cfg\s*\((?P<predicate>.*)\)\s*', re.DOTALL)
CONDITIONAL_ATTRIBUTE_PATTERN = re.compile(r'\s*cfg_attr\s*\((?P<arguments>.*)\)\s*', re.DOTALL)
ARGUMENT_DELIMITER_PATTERN = re.compile(r'[(\[{]|[)\]}]|,')
CONFIGURATION_TOKEN_PATTERN = re.compile(r'\w+|[(),=]')
TEST_CONFIGURATION_NAME = 'test'
ALL_OPERATOR = 'all'
ANY_OPERATOR = 'any'
NOT_OPERATOR = 'not'
ARGUMENTS_OPENER = '('
ARGUMENTS_CLOSER = ')'
ARGUMENT_SEPARATOR = ','
KEY_VALUE_SEPARATOR = '='
PATH_ATTRIBUTE_PATTERN = re.compile(r'\s*path\s*=\s*"(?P<path>[^"]*)"\s*')
MODULE_DECLARATION_PATTERN = re.compile(r'\bmod\s+(?P<name>\w+)\s*;')
INLINE_MODULE_PATTERN = re.compile(r'\bmod\s+(?P<name>\w+)\s*\{')
USE_STATEMENT_PATTERN = re.compile(r'\buse\b[^;]*;')
SLEEP_ALIAS_PATTERN = re.compile(rf"\b(?:{'|'.join(SLEEP_FUNCTION_NAMES)})\s+as\s+(?P<alias>[A-Za-z]\w*)")
SHELL_SLEEP_PATTERN = re.compile(rf'{SHELL_SLEEP_PROGRAM}(?=\s|\\\r?\n|\Z)')
SCRIPT_LEXEME_PATTERN = re.compile(r'''\\.|'[^']*'|"(?:\\.|[^"\\])*"|(?P<comment>(?:(?<=[\s;&|()<>])|^)\#[^\n]*)''', re.DOTALL)
STRING_ESCAPE_PATTERN = re.compile(r'\\(?:\n\s*|x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]{1,6}\}|.)', re.DOTALL)
LINE_CONTINUATION_START = '\\\n'
BYTE_ESCAPE_START = '\\x'
UNICODE_ESCAPE_START = '\\u{'
UNICODE_ESCAPE_END = '}'
HEXADECIMAL_BASE = 16
CHARACTER_BY_ESCAPE = {'n': '\n', 't': '\t', 'r': '\r', '0': '\0'}


class StringLiteral(NamedTuple):
    offset: int
    text: str
    is_raw: bool


class LexedRust(NamedTuple):
    code: str
    literals: Sequence[StringLiteral]


class Span(NamedTuple):
    start: int
    end: int


class AttributeRun(NamedTuple):
    span: Span
    marks_test: bool
    path: Optional[str]


class ModuleDeclaration(NamedTuple):
    name: str
    offset: int
    path: Optional[str]
    enclosing_inline_modules: Sequence[str]


class ConfigurationPredicate(NamedTuple):
    name: str
    arguments: Optional[Sequence['ConfigurationPredicate']]


class ParsedRust(NamedTuple):
    lexed: LexedRust
    test_spans: Sequence[Span]
    declarations: Sequence[ModuleDeclaration]


class Finding(NamedTuple):
    file: Path
    line: int


class UnresolvedTestModule(Exception):
    """A test module declaration names no file of the tree."""


def blank(text: str) -> str:
    """Replace every character but a newline with a space, so offsets and line numbers hold."""
    return BLANKED_CHARACTER_PATTERN.sub(' ', text)


def find_block_comment_end(text: str, start: int) -> int:
    """Return the offset just past the block comment opened at the start, nested comments included."""
    depth = 0
    for delimiter in BLOCK_COMMENT_DELIMITER_PATTERN.finditer(text, start):
        depth += 1 if delimiter.group() == BLOCK_COMMENT_OPENER else -1
        if depth == 0:
            return delimiter.end()
    return len(text)


def lex_rust(text: str) -> LexedRust:
    """Return the Rust text with every comment and literal blanked, beside the string literals it holds."""
    code_parts: List[str] = []
    literals: List[StringLiteral] = []
    position = 0
    while (lexeme := LEXEME_PATTERN.search(text, position)) is not None:
        end = find_block_comment_end(text, lexeme.start()) if lexeme.group('block_comment') else lexeme.end()
        is_raw = lexeme.group('raw_string') is not None
        body_group = 'raw_body' if is_raw else 'body' if lexeme.group('string') is not None else None
        if body_group is not None:
            literals.append(StringLiteral(lexeme.start(body_group), lexeme.group(body_group), is_raw))
        code_parts.append(text[position:lexeme.start()])
        code_parts.append(blank(text[lexeme.start():end]))
        position = end
    code_parts.append(text[position:])
    return LexedRust(''.join(code_parts), literals)


def find_closing_bracket(code: str, opening: int) -> int:
    """Return the offset just past the bracket that closes the one at the opening offset."""
    depth = 0
    for bracket in BRACKET_PATTERN.finditer(code, opening):
        depth += 1 if bracket.group() in OPENING_BRACKETS else -1
        if depth == 0:
            return bracket.end()
    return len(code)


def find_item_end(code: str, start: int) -> int:
    """Return the offset just past the item with a body that starts at the offset: its first semicolon or braced body outside parentheses and brackets."""
    depth = 0
    for delimiter in ITEM_DELIMITER_PATTERN.finditer(code, start):
        token = delimiter.group()
        if token in GROUP_OPENERS:
            depth += 1
        elif token in GROUP_CLOSERS:
            depth -= 1
        elif depth == 0 and token == ITEM_TERMINATOR:
            return delimiter.end()
        elif depth == 0 and token == BODY_OPENER:
            return find_closing_bracket(code, delimiter.start())
        elif depth == 0 and token == BODY_CLOSER:
            return delimiter.start()
    return len(code)


def find_block_expression_end(code: str, start: int) -> Optional[int]:
    """Return the offset just past the last block of the block-like expression that starts at the offset, or none when the expression is not block-like."""
    if BLOCK_EXPRESSION_PATTERN.match(code, start) is None:
        return None
    end = find_item_end(code, start)
    while PATTERN_CONTINUATION_PATTERN.match(code, end) or ELSE_PATTERN.match(code, end):
        end = find_item_end(code, end)
    return end


def find_statement_end(code: str, start: int, ends_at_comma: bool) -> int:
    """Return the offset just past the statement or expression that starts at the offset: its own semicolon, comma or match arm outside every bracket, else the close of the brackets around it."""
    depth = 0
    for delimiter in STATEMENT_DELIMITER_PATTERN.finditer(code, start):
        token = delimiter.group()
        if token in OPENING_BRACKETS:
            depth += 1
        elif token in CLOSING_BRACKETS and depth == 0:
            return delimiter.start()
        elif token in CLOSING_BRACKETS:
            depth -= 1
        elif depth == 0 and token == ITEM_TERMINATOR:
            return delimiter.end()
        elif depth == 0 and token == ARGUMENT_SEPARATOR and ends_at_comma:
            return delimiter.end()
        elif depth == 0 and token == MATCH_ARM_ARROW:
            return find_expression_end(code, delimiter.end(), ends_at_comma=True)
    return len(code)


def find_expression_end(code: str, start: int, ends_at_comma: bool) -> int:
    """Return the offset just past the statement or expression that starts at the offset, a block-like one ending at its last block unless a method call or question mark follows."""
    block_end = find_block_expression_end(code, start)
    if block_end is None:
        return find_statement_end(code, start, ends_at_comma)
    if EXPRESSION_CONTINUATION_PATTERN.match(code, block_end):
        return find_statement_end(code, block_end, ends_at_comma)
    return block_end


def find_enclosing_opener(code: str, offset: int) -> Optional[str]:
    """Return the opening bracket that most closely encloses the offset, or none at the top level."""
    openers: List[str] = []
    for bracket in BRACKET_PATTERN.finditer(code, 0, offset):
        if bracket.group() in OPENING_BRACKETS:
            openers.append(bracket.group())
        elif openers:
            openers.pop()
    return openers[-1] if openers else None


def find_attributed_end(code: str, start: int) -> int:
    """Return the offset just past what the attributes before the offset apply to: an item to the close of its body or its semicolon, a statement or expression whole."""
    item = ITEM_START_PATTERN.match(code, start)
    if (item is not None and item.group('keyword') in BODY_ITEM_KEYWORDS) or BRACED_MACRO_PATTERN.match(code, start):
        return find_item_end(code, start)
    if item is not None:
        return find_statement_end(code, start, ends_at_comma=False)
    enclosing = find_enclosing_opener(code, start)
    is_listed = enclosing in GROUP_OPENERS or (enclosing == BODY_OPENER and FIELD_START_PATTERN.match(code, start) is not None)
    return find_expression_end(code, start, ends_at_comma=is_listed)

def read_configuration_tokens(lexed: LexedRust, span: Span) -> Sequence[str]:
    """Return the tokens of the cfg predicate text in the span, each key's value read from the string literal after its equals sign."""
    literal_offsets = [literal.offset for literal in lexed.literals]
    tokens: List[str] = []
    for token in CONFIGURATION_TOKEN_PATTERN.finditer(lexed.code, span.start, span.end):
        tokens.append(token.group())
        if token.group() == KEY_VALUE_SEPARATOR:
            value_index = bisect.bisect_right(literal_offsets, token.start())
            tokens.append(lexed.literals[value_index].text if value_index < len(lexed.literals) else '')
    return tokens


def parse_configuration_predicate(tokens: Sequence[str], position: int) -> Tuple[ConfigurationPredicate, int]:
    """Parse the cfg predicate that starts at the token position, returning it and the position past it."""
    name = tokens[position]
    position += 1
    if position < len(tokens) and tokens[position] == KEY_VALUE_SEPARATOR:
        return ConfigurationPredicate(name + KEY_VALUE_SEPARATOR + tokens[position + 1], None), position + 2
    if position >= len(tokens) or tokens[position] != ARGUMENTS_OPENER:
        return ConfigurationPredicate(name, None), position
    position += 1
    arguments: List[ConfigurationPredicate] = []
    while tokens[position] != ARGUMENTS_CLOSER:
        argument, position = parse_configuration_predicate(tokens, position)
        arguments.append(argument)
        if tokens[position] == ARGUMENT_SEPARATOR:
            position += 1
    return ConfigurationPredicate(name, arguments), position + 1


def is_connective(predicate: ConfigurationPredicate) -> bool:
    """Whether the predicate is an all, an any or a not over its arguments, where any other predicate is one name that a setting decides."""
    return predicate.arguments is not None and predicate.name in (ALL_OPERATOR, ANY_OPERATOR, NOT_OPERATOR)


def configuration_name(predicate: ConfigurationPredicate) -> str:
    """Return the name a setting decides a predicate that is no connective by: its own text."""
    if predicate.arguments is None:
        return predicate.name
    return f'{predicate.name}{ARGUMENTS_OPENER}{ARGUMENT_SEPARATOR.join(map(configuration_name, predicate.arguments))}{ARGUMENTS_CLOSER}'


def configuration_names(predicate: ConfigurationPredicate) -> Set[str]:
    """Return every name the predicate's value depends on."""
    if not is_connective(predicate):
        return {configuration_name(predicate)}
    return set().union(*map(configuration_names, predicate.arguments))


def evaluate_configuration(predicate: ConfigurationPredicate, setting: Dict[str, bool]) -> bool:
    """Return whether the predicate holds under the setting of its names."""
    if not is_connective(predicate):
        return setting[configuration_name(predicate)]
    values = [evaluate_configuration(argument, setting) for argument in predicate.arguments]
    if predicate.name == ALL_OPERATOR:
        return all(values)
    if predicate.name == ANY_OPERATOR:
        return any(values)
    return not any(values)


def settings_of_other_names(predicate: ConfigurationPredicate) -> Iterable[Dict[str, bool]]:
    """Yield every setting of the predicate's names other than test."""
    names = sorted(configuration_names(predicate) - {TEST_CONFIGURATION_NAME})
    for values in itertools.product((False, True), repeat=len(names)):
        yield dict(zip(names, values))


def compiles_for_tests_alone(predicate: ConfigurationPredicate) -> bool:
    """Whether some setting of the names other than test makes the predicate hold with test set and fail with test unset."""
    return any(
        evaluate_configuration(predicate, {**setting, TEST_CONFIGURATION_NAME: True})
        and not evaluate_configuration(predicate, {**setting, TEST_CONFIGURATION_NAME: False})
        for setting in settings_of_other_names(predicate)
    )


def can_hold_with_test(predicate: ConfigurationPredicate) -> bool:
    """Whether some setting of the names other than test makes the predicate hold with test set."""
    return any(evaluate_configuration(predicate, {**setting, TEST_CONFIGURATION_NAME: True}) for setting in settings_of_other_names(predicate))


def split_arguments(code: str, arguments: Span) -> Sequence[Span]:
    """Return the span of each argument of a bracketed list, split at its top-level commas."""
    spans: List[Span] = []
    depth = 0
    start = arguments.start
    for delimiter in ARGUMENT_DELIMITER_PATTERN.finditer(code, arguments.start, arguments.end):
        token = delimiter.group()
        if token in OPENING_BRACKETS:
            depth += 1
        elif token != ARGUMENT_SEPARATOR:
            depth -= 1
        elif depth == 0:
            spans.append(Span(start, delimiter.start()))
            start = delimiter.end()
    spans.append(Span(start, arguments.end))
    return spans


def read_configuration_predicate(lexed: LexedRust, predicate: Span) -> ConfigurationPredicate:
    """Parse the cfg predicate whose text the span holds."""
    return parse_configuration_predicate(read_configuration_tokens(lexed, predicate), 0)[0]


def marks_test(lexed: LexedRust, attribute: Span) -> bool:
    """Whether an attribute's content compiles its item for tests: a test function attribute, a cfg whose predicate compiles for tests alone, or a cfg_attr that can carry either with test set."""
    if TEST_FUNCTION_ATTRIBUTE_PATTERN.fullmatch(lexed.code, attribute.start, attribute.end):
        return True
    configuration = CONFIGURATION_ATTRIBUTE_PATTERN.fullmatch(lexed.code, attribute.start, attribute.end)
    if configuration is not None:
        return compiles_for_tests_alone(read_configuration_predicate(lexed, Span(*configuration.span('predicate'))))
    conditional = CONDITIONAL_ATTRIBUTE_PATTERN.fullmatch(lexed.code, attribute.start, attribute.end)
    if conditional is None:
        return False
    predicate, *carried = split_arguments(lexed.code, Span(*conditional.span('arguments')))
    return can_hold_with_test(read_configuration_predicate(lexed, predicate)) and any(marks_test(lexed, carried_attribute) for carried_attribute in carried)


def read_path_attribute(attribute_text: str) -> Optional[str]:
    """Return the file a path attribute names, or none for any other attribute."""
    path_attribute = PATH_ATTRIBUTE_PATTERN.fullmatch(attribute_text)
    return path_attribute.group('path') if path_attribute else None


def find_attribute_runs(text: str, lexed: LexedRust) -> Tuple[Sequence[AttributeRun], bool]:
    """Return each run of outer attributes with the item it applies to, and whether an inner attribute compiles the whole file for tests alone."""
    code = lexed.code
    runs: List[AttributeRun] = []
    whole_file_is_test = False
    run_start: Optional[int] = None
    run_marks_test = False
    run_path: Optional[str] = None
    previous_end = -1
    for start in ATTRIBUTE_START_PATTERN.finditer(code):
        if start.start() < previous_end:
            continue
        end = find_closing_bracket(code, start.end() - 1)
        content = Span(start.end(), end - 1)
        if start.group('inner'):
            whole_file_is_test = whole_file_is_test or marks_test(lexed, content)
            previous_end = end
            continue
        if run_start is None or code[previous_end:start.start()].strip():
            if run_start is not None:
                runs.append(AttributeRun(Span(run_start, find_attributed_end(code, previous_end)), run_marks_test, run_path))
            run_start, run_marks_test, run_path = start.start(), False, None
        run_marks_test = run_marks_test or marks_test(lexed, content)
        run_path = read_path_attribute(text[start.end():end - 1]) or run_path
        previous_end = end
    if run_start is not None:
        runs.append(AttributeRun(Span(run_start, find_attributed_end(code, previous_end)), run_marks_test, run_path))
    return runs, whole_file_is_test


def find_inline_modules(code: str) -> Sequence[Tuple[str, Span]]:
    """Return the name and braced body of every inline module."""
    return [(module.group('name'), Span(module.end() - 1, find_closing_bracket(code, module.end() - 1))) for module in INLINE_MODULE_PATTERN.finditer(code)]


def find_module_declarations(code: str, runs: Sequence[AttributeRun]) -> Sequence[ModuleDeclaration]:
    """Return every module declaration that names a file, with its path attribute and the inline modules around it."""
    path_by_item_end = {run.span.end: run.path for run in runs}
    inline_modules = find_inline_modules(code)
    return [
        ModuleDeclaration(
            declaration.group('name'),
            declaration.start(),
            path_by_item_end.get(declaration.end()),
            [name for name, body in inline_modules if body.start < declaration.start() < body.end],
        )
        for declaration in MODULE_DECLARATION_PATTERN.finditer(code)
    ]


def parse_rust(text: str) -> ParsedRust:
    """Parse a Rust file into its lexed text, the spans compiled for tests alone and its module declarations."""
    lexed = lex_rust(text)
    runs, whole_file_is_test = find_attribute_runs(text, lexed)
    test_spans = [Span(0, len(text))] if whole_file_is_test else [run.span for run in runs if run.marks_test]
    return ParsedRust(lexed, test_spans, find_module_declarations(lexed.code, runs))


def is_in_spans(offset: int, spans: Sequence[Span]) -> bool:
    """Whether the offset falls inside any of the spans."""
    return any(span.start <= offset < span.end for span in spans)


def is_under_test_directory(file: Path) -> bool:
    """Whether the file sits under a tests directory."""
    return TEST_DIRECTORY_NAME in file.parent.parts


def module_directory(file: Path) -> Path:
    """Return the directory where the modules a file declares live."""
    return file.parent if file.name in MOD_RS_FILE_NAMES else file.parent / file.stem


def normalize(path: Path) -> Path:
    """Collapse the parent steps of a relative path."""
    return Path(os.path.normpath(path))


def resolve_module_file(file: Path, declaration: ModuleDeclaration, files: Set[Path]) -> Path:
    """Return the file a module declaration names, refusing one that names no file of the tree."""
    inline_directory = module_directory(file).joinpath(*declaration.enclosing_inline_modules)
    if declaration.path is not None:
        directory = inline_directory if declaration.enclosing_inline_modules else file.parent
        candidates = [normalize(directory / declaration.path)]
    else:
        candidates = [inline_directory / f'{declaration.name}{RUST_SUFFIX}', inline_directory / declaration.name / MOD_FILE_NAME]
    for candidate in candidates:
        if candidate in files:
            return candidate
    raise UnresolvedTestModule(f'{file}: the test module {declaration.name} names no file of the tree; looked for {", ".join(map(str, candidates))}')


def files_beneath(directory: Path, files: Iterable[Path]) -> Set[Path]:
    """Return every file under the directory."""
    return {file for file in files if directory in file.parents}


def collect_test_files(parsed: Dict[Path, ParsedRust], files: Set[Path]) -> Set[Path]:
    """Return every file compiled for tests alone: under a tests directory, or named by a test module declaration, with every file beneath it."""
    test_files = {file for file in files if is_under_test_directory(file)}
    while True:
        named = {
            resolve_module_file(file, declaration, files)
            for file, parsed_file in parsed.items()
            for declaration in parsed_file.declarations
            if (file in test_files or is_in_spans(declaration.offset, parsed_file.test_spans))
            and not (declaration.path is None and is_under_test_directory(file))
        }
        added = named - test_files
        if not added:
            return test_files
        test_files |= added
        for file in added:
            test_files |= files_beneath(module_directory(file), files)


def collect_sleep_aliases(use_statements: Iterable[str]) -> Set[str]:
    """Return every name the use statements give a sleep function."""
    return {alias.group('alias') for statement in use_statements for alias in SLEEP_ALIAS_PATTERN.finditer(statement)}


def compile_sleep_reference_pattern(aliases: Set[str]) -> re.Pattern:
    """Return the pattern of a sleep named in code, never as a method, a field or a definition: a sleep function bare or at the end of a path, or an alias bare."""
    function_names = '|'.join(SLEEP_FUNCTION_NAMES)
    alias_names = '|'.join(map(re.escape, sorted(aliases, key=len, reverse=True)))
    alias_alternative = rf"|(?<![\w.':])(?:{alias_names})" if aliases else ''
    return re.compile(rf"(?P<definition>\bfn\s+)?(?:(?<![\w.'])(?:{function_names}){alias_alternative})\b(?!\s*:(?!:))")


class LineIndex:
    """Turns an offset of a text into its line number."""

    def __init__(self, text: str):
        """Note where each line of the text starts."""
        self.line_starts = [0] + [match.end() for match in re.finditer('\n', text)]

    def line_of(self, offset: int) -> int:
        """Return the one-based line number of the offset."""
        return bisect.bisect_right(self.line_starts, offset)


def decode_escape(escape: str) -> str:
    """Return the characters one escape of a Rust string literal stands for, none for a line continuation."""
    if escape.startswith(LINE_CONTINUATION_START):
        return ''
    if escape.startswith(BYTE_ESCAPE_START):
        return chr(int(escape[len(BYTE_ESCAPE_START):], HEXADECIMAL_BASE))
    if escape.startswith(UNICODE_ESCAPE_START):
        return chr(int(escape[len(UNICODE_ESCAPE_START):-len(UNICODE_ESCAPE_END)], HEXADECIMAL_BASE))
    return CHARACTER_BY_ESCAPE.get(escape[1], escape[1])


def decode_string_literal(literal: StringLiteral) -> Tuple[str, Sequence[int]]:
    """Return the value a string literal holds, beside the offset in its source text that each character of the value comes from."""
    if literal.is_raw:
        return literal.text, range(len(literal.text))
    characters: List[str] = []
    source_offsets: List[int] = []
    position = 0
    for escape in STRING_ESCAPE_PATTERN.finditer(literal.text):
        characters.append(literal.text[position:escape.start()])
        source_offsets.extend(range(position, escape.start()))
        decoded = decode_escape(escape.group())
        characters.append(decoded)
        source_offsets.extend([escape.start()] * len(decoded))
        position = escape.end()
    characters.append(literal.text[position:])
    source_offsets.extend(range(position, len(literal.text)))
    return ''.join(characters), source_offsets


def find_shell_sleep(literal: StringLiteral) -> Optional[int]:
    """Return the source offset of the shell sleep a string literal's value holds, or none."""
    value, source_offsets = decode_string_literal(literal)
    command = SHELL_SLEEP_PATTERN.search(value)
    return None if command is None else literal.offset + source_offsets[command.start()]


def find_rust_sleep_lines(parsed: ParsedRust, text: str) -> Set[int]:
    """Return the line of every sleep the test spans of a Rust file name in code or run through a shell string."""
    code = parsed.lexed.code
    lines = LineIndex(text)
    use_matches = list(USE_STATEMENT_PATTERN.finditer(code))
    use_statements = [Span(statement.start(), statement.end()) for statement in use_matches]
    sleep_reference = compile_sleep_reference_pattern(collect_sleep_aliases(statement.group() for statement in use_matches))
    code_offsets = [
        reference.start()
        for reference in sleep_reference.finditer(code)
        if reference.group('definition') is None and not is_in_spans(reference.start(), use_statements)
    ]
    literal_offsets = [offset for offset in map(find_shell_sleep, parsed.lexed.literals) if offset is not None]
    return {lines.line_of(offset) for offset in code_offsets + literal_offsets if is_in_spans(offset, parsed.test_spans)}


def find_script_sleep_lines(text: str) -> Set[int]:
    """Return the line of every shell sleep a script runs, its comments left out."""
    commands = SCRIPT_LEXEME_PATTERN.sub(lambda lexeme: blank(lexeme.group()) if lexeme.group('comment') else lexeme.group(), text)
    lines = LineIndex(commands)
    return {lines.line_of(command.start()) for command in SHELL_SLEEP_PATTERN.finditer(commands)}


def find_sleeps(texts: Dict[Path, str]) -> Sequence[Finding]:
    """Return every sleep in the test code of the texts, ordered by file and line."""
    files = set(texts)
    parsed = {file: parse_rust(text) for file, text in texts.items() if file.suffix == RUST_SUFFIX}
    test_files = collect_test_files(parsed, files)
    findings = []
    for file, text in texts.items():
        if file in parsed and file in test_files:
            lines = find_rust_sleep_lines(parsed[file]._replace(test_spans=[Span(0, len(text))]), text)
        elif file in parsed:
            lines = find_rust_sleep_lines(parsed[file], text)
        elif file in test_files:
            lines = find_script_sleep_lines(text)
        else:
            lines = set()
        findings.extend(Finding(file, line) for line in lines)
    return sorted(findings)


def list_scanned_files(root: Path) -> Sequence[Path]:
    """Return every file of the scanned roots the tree holds, tracked or not ignored, relative to the root."""
    listing = subprocess.run(
        ['git', '-C', str(root), 'ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', *SCANNED_ROOTS],
        check=True, capture_output=True, text=True,
    )
    return [Path(name) for name in listing.stdout.split('\0') if name and (root / name).is_file()]


def render_finding(finding: Finding, texts: Dict[Path, str]) -> str:
    """Render one sleep as its file, its line number and the line's text."""
    line_text = texts[finding.file].split('\n')[finding.line - 1].strip()
    return f'{finding.file}:{finding.line}: {line_text}'


def main() -> int:
    """Read the scanned roots, print every sleep in their test code and its count on standard error, and exit nonzero when there is one."""
    texts = {file: (REPOSITORY_ROOT / file).read_text(encoding='utf-8', errors='replace') for file in list_scanned_files(REPOSITORY_ROOT)}
    try:
        findings = find_sleeps(texts)
    except UnresolvedTestModule as unresolved:
        sys.stderr.write(f'{unresolved}\n')
        return 2
    for finding in findings:
        sys.stderr.write(render_finding(finding, texts) + '\n')
    if findings:
        sys.stderr.write(f'sleeps in test code: {len(findings)}\n')
    return 1 if findings else 0


if __name__ == '__main__':
    sys.exit(main())
