# Representação Intermediária

**Status:** Concluída

O Crusty usa código de três endereços (TAC, *Three-Address Code*), em `src/ir/`. Ele fica entre a AST já validada e o backend x86-64:

```
AST
  ↓  lower_program            src/ir/lower.rs
TacProgram
  ↓  optimize                 src/codegen/inter/opt/
TacProgram
  ├→ assembly x86-64          src/codegen/last/
  └→ interpretador (--run)    src/ir/interp.rs
```

`--dump-ir` imprime a TAC depois das otimizações:

```
fn sum(n: i32) {
    total = 0
    i = 0
  L0:
    t0 = i < n
    if t0 goto L1 else goto L3
```

## Tipos (`src/ir/tac.rs`)

Cada instrução guarda o tipo da operação: `I8`, `U8`, `I16`, `U16`, `I32`, `U32`, `I64`, `U64`, `F32` ou `F64`. Largura e sinal não são adivinhados depois.

Valores de até 32 bits circulam já estendidos para 32 bits. Passar de 32 para 64 bits, estreitar ou trocar entre inteiro e ponto flutuante é sempre uma instrução `Cast`.

## Operandos

| Operando | Significado |
|---|---|
| `Temp` | Resultado intermediário |
| `Var` | Variável local ou parâmetro cujo endereço nunca é usado |
| `Addr` | Endereço de um espaço no frame: arrays, structs e variáveis com `&` |
| `Global` | Endereço de um objeto estático |
| `Const` | Inteiro, ponto flutuante ou string |

## Instruções

| Grupo | Instruções |
|---|---|
| Cálculo | `BinOp`, `UnOp`, `Copy`, `Cast` |
| Memória | `Load`, `Store`, `CopyBlock`, `ZeroBlock` |
| Fluxo | `Label`, `Jump`, `CondJump`, `Return` |
| Chamada | `Call`, com o tipo de cada argumento e do retorno |

Só `Load`, `Store` e os blocos tocam a memória. Por isso um passe de otimização sabe, olhando a instrução, o que ela pode mudar.

## Lowering (`src/ir/lower.rs`)

- `&&`, `||` e o ternário viram desvios: o lado que não deve rodar não roda.
- Cada variável recebe um nome único, então a de um bloco interno não sobrescreve a de fora.
- Structs são tratadas pelo endereço. Uma função que devolve struct recebe um parâmetro oculto com o lugar onde escrever.
- `static` local vira um objeto global com nome `funcao.variavel`.
- Globais são calculadas em compilação e guardadas como bytes, com a lista de ponteiros a preencher pelo linker.

## Grafo de fluxo (`src/ir/cfg.rs`)

`build_cfg` divide a função em blocos básicos. Um bloco começa na primeira instrução, em um rótulo ou logo depois de um desvio ou `return`. Vivacidade, dominadores e contagem de definições ficam em `src/codegen/inter/flow.rs`.

## Interpretador (`src/ir/interp.rs`)

Executa a TAC sem assembler nem sistema operacional, com memória conferida: ponteiro nulo, `free` duplicado, divisão por zero e recursão sem fim viram mensagem de erro. É o que roda no playground e, nos testes, uma segunda opinião sobre o código nativo.

## Limites

Não há ponteiro para função, `union`, `goto`, campos de bits nem arrays de tamanho variável.
