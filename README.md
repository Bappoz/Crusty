# Crusty — Compilador C em Rust

Crusty lê um subconjunto de C, traduz para um código intermediário, otimiza e gera assembly x86-64 (System V ABI, Linux). Começou como projeto da disciplina de Compiladores 1.

**[Experimente no navegador](https://bappoz.github.io/Crusty/playground/)**: o compilador roda dentro da página (WebAssembly) e mostra a saída, o código intermediário e o assembly em cada nível de otimização.

## O que funciona

- Tipos `char`, `short`, `int`, `long` (com e sem sinal), `_Bool`, `float`, `double`, ponteiros, arrays de tamanho fixo (inclusive de várias dimensões), `struct` (aninhada, por valor e por ponteiro), `enum` e `typedef`.
- Todas as estruturas de controle, `&&` e `||` com curto-circuito, ternário, vírgula, `sizeof`, casts e inicializadores com chaves.
- Globais, `static` local, protótipos, recursão e chamadas com qualquer número de argumentos.
- `#define` (com e sem parâmetros), `#undef` e `#include` dos cabeçalhos padrão mais comuns.
- `printf` com o formato conferido em compilação, mais partes de `stdlib.h`, `string.h` e `math.h`.

### Como sabemos que está certo

O mesmo programa é compilado pelo gcc e pelo Crusty, e os dois precisam imprimir a mesma coisa e terminar com o mesmo código. Isso vale para cada nível de otimização, no executável e no interpretador, com os programas de `tests/programs/` e com programas C gerados ao acaso a cada `cargo test`. Detalhes em [TESTER.md](TESTER.md).

### O que ainda não existe

- `#if`, `#ifdef` e `#include "arquivo.h"` (são recusados com erro, não ignorados).
- `union`, `goto`, campos de bits, ponteiro para função, arrays de tamanho variável, `long double`.
- Funções próprias com número variável de argumentos.
- Compilação de vários arquivos em uma chamada: gere os `.o` com `--emit=obj` e una com o `gcc`.

O `gcc` é usado só para montar e linkar o assembly que o Crusty gera.

## Estrutura do projeto

```
src/
├── lexer/       Análise léxica — transforma código-fonte em tokens
├── parser/      Análise sintática — constrói a AST via Pratt parsing
├── analyser/    Análise semântica — tabela de símbolos, escopos, verificação de tipos
├── ir/          Código intermediário (TAC) com tipos, grafo de fluxo e interpretador
├── codegen/     Otimizações sobre a TAC (inter/), alocação de registradores e backend x86-64 (last/)
├── common/      Estruturas compartilhadas: AST, erros, spans, utilitários
├── examples/    Arquivos .c de exemplo usados em testes e demonstrações
└── tests/       Testes unitários por módulo
tests/           Testes de integração, de ponta a ponta e comparação com o gcc
web/             Página do playground
docs/            Documentação técnica de cada fase do compilador
```

## Começando

Instruções completas de instalação e configuração do ambiente (Rust, `gcc`, verificação de toolchain) estão em [INSTALL.md](INSTALL.md).

Resumo rápido:

```bash
rustup update stable
cargo build --release
cargo run --release -- src/examples/hello_world.c
./hello_world
```

## Uso

```bash
crusty [flags] <arquivo>
```

Principais flags (lista completa em `crusty` sem argumentos):

| Flag | Efeito |
|---|---|
| `--dump-tokens` | Lista os tokens emitidos pelo lexer |
| `--dump-ast` | Imprime a AST |
| `--dump-ir` | Imprime o código intermediário já otimizado |
| `--run` | Executa no interpretador, sem gerar arquivo nem precisar do `gcc` |
| `--only-lex` / `--only-parse` / `--only-semantic` | Para o pipeline no estágio indicado |
| `-S`, `--emit-asm` / `--emit=asm` | Para após emitir o assembly x86-64 (`.s`) |
| `--emit=obj` | Para após montar o objeto (`.o`), sem linkar |
| `--emit=exe` | Monta e linka um executável ELF rodável (padrão) |
| `-o <arquivo>`, `--out-dir <dir>`, `--out-name <nome>` | Controlam o caminho/nome de saída |
| `-O0`\|`-O1`\|`-O2`\|`-O3`, `--opt-level <n>` | Nível de otimização (a partir de `-O1`, usa registradores) |

Exemplo gerando e executando um binário:

```bash
cargo run --release -- src/examples/simple.c -o /tmp/simple
/tmp/simple; echo "exit: $?"
```

## Funcionalidades implementadas

**Lexer**
- Literais inteiros (decimal, octal, hexadecimal) com o tipo que o C manda, float, string e char
- Macros com e sem parâmetros
- Todos os operadores C: aritméticos, relacionais, lógicos, bitwise, atribuição composta, `->`, `++`, `--`
- 30+ palavras-chave: `if`, `while`, `for`, `do`, `switch`, `typedef`, `enum`, `struct`, `sizeof`, etc.
- Rastreamento de spans (linha/coluna) para mensagens de erro precisas
- Recuperação de erros (continua após erro léxico)

**Parser (Pratt)**
- Declarações globais: função, variável, struct, enum, typedef
- Statements: `if`/`else`, `while`, `do-while`, `for`, `switch`/`case`, `return`, `break`, `continue`
- Expressões com precedência completa: cast, `sizeof`, ternário, acesso a membro (`.`, `->`)
- Recuperação de erros (sincroniza em `;` ou `}`)

**Analisador Semântico**
- Tabela de símbolos com escopos aninhados
- Detecção de variáveis não declaradas e redeclarações
- Registro de structs e resolução de campos (`.`, `->`)
- Registro e resolução de aliases de typedef
- Registro de variantes de enum como constantes `int`
- Inferência de tipo para expressões
- Verificação de tipo em atribuições e operações binárias
- Conversões aritméticas usuais, com sinal
- Conferência do formato do `printf` com os argumentos
- Detecção de atribuição a `const`

**Código intermediário e otimizações**
- TAC (código de três endereços) em que toda operação tem tipo e largura; dá para ver com `--dump-ir`
- Os passes repetem até nada mudar:

| Nível | Passes |
|---|---|
| `-O0` | nenhum; cada valor tem lugar fixo na pilha |
| `-O1` | cálculo de constantes e eliminação de código morto |
| `-O2` | mais propagação de cópias e reaproveitamento de expressões repetidas |
| `-O3` | mais remoção de contas invariantes dos laços e inlining |

**Backend x86-64**
- Convenção System V: inteiros em `rdi`..`r9`, ponto flutuante em `xmm0`..`xmm7`, o resto na pilha
- Alocação de registradores por varredura linear, que dá prioridade ao que é usado dentro de laços
- Comparação e desvio emitidos juntos, comparações de ponto flutuante corretas com NaN
- Otimizador peephole sobre o assembly emitido
- Emissão de `.s`, montagem de `.o` e link de executável via `gcc`

**Interpretador**
- Executa a mesma TAC com memória conferida: ponteiro nulo, `free` duplicado e recursão sem fim viram mensagem de erro

## Testes

Cobertura completa (testes unitários e testes com arquivos `.c` reais, executados de ponta a ponta) está documentada em [TESTER.md](TESTER.md).

Resumo rápido:

```bash
cargo test --all          # unitários, integração, ponta a ponta e comparação com o gcc
cargo clippy -- -D warnings
cargo fmt --check
```

## Documentação técnica

- [Lexer](docs/lexer.md) — scanner, tokens, erros léxicos
- [Parser](docs/parser.md) — Pratt parser, AST, recuperação de erros
- [Analisador Semântico](docs/semantic.md) — tabela de símbolos, verificação de tipos
- [Precedência de Operadores C](docs/c_operator_precedence.md) — tabela C11 e mapeamento para binding powers
- [INSTALL.md](INSTALL.md) — como preparar o ambiente e compilar o projeto
- [TESTER.md](TESTER.md) — como rodar e interpretar todos os testes

## Contribuidores

| Nome | GitHub / contato |
|---|---|
| Lucas Andrade Zanetti | [@Bappoz](https://github.com/Bappoz) |
| Gustavo Xavier | [@guxvr](https://github.com/guxvr) |
| Hugo Freitas Silva | [@HugoFreitass](https://github.com/HugoFreitass) |
| Matheus Lemes | [@matheuslemesam](https://github.com/matheuslemesam) |
| Philipe Caetano | philipe2015amancio@hotmail.com |
