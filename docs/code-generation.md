# Geração de Código

**Status:** Concluída

A etapa final do compilador (*backend*) é responsável por traduzir o Código de Três Endereços (TAC) para código assembly x86-64 (utilizando sintaxe AT&T) que respeita a convenção de chamada System V AMD64 ABI. Toda a implementação dessa etapa reside em `src/codegen/last/`.

## Registradores e pilha (`frame.rs`, `reg_alloc.rs`)

Em `-O0`, cada valor tem um lugar fixo na pilha. A partir de `-O1`, o alocador por **varredura linear** percorre os intervalos de vida e entrega um registrador a cada um. Quando faltam registradores, vai para a pilha o valor menos usado, e usos dentro de laços contam mais.

| Registradores | Uso |
|---|---|
| `%rbx`, `%r12`–`%r15` | Valores que atravessam chamadas |
| `%rsi`, `%rdi`, `%r8`–`%r10` | Valores que não atravessam chamadas |
| `%xmm8`–`%xmm15` | Ponto flutuante que não atravessa chamadas |
| `%rax`, `%rcx`, `%rdx`, `%xmm0`, `%xmm1` | Rascunho da seleção de instruções |

Arrays, structs e variáveis com endereço sempre ficam no frame, cujo tamanho é múltiplo de 16.

## Convenção de chamada (`abi.rs`)

- Inteiros e ponteiros: `%rdi`, `%rsi`, `%rdx`, `%rcx`, `%r8`, `%r9`. Ponto flutuante: `%xmm0` a `%xmm7`. O resto vai na pilha.
- Retorno em `%rax` ou `%xmm0`.
- Antes de uma função variádica, como `printf`, `%al` recebe a quantidade de registradores `xmm` usados.

## Seleção de instruções (`x86_64.rs`)

- Uma comparação usada só por um desvio vira `cmp` seguido do salto, sem guardar o 0 ou 1.
- Comparações de ponto flutuante tratam NaN como o C manda.
- Conversões entre `unsigned long` e `double` funcionam em toda a faixa.
- Blocos pequenos são copiados com `mov`; os grandes, com `rep movsb`.
- Globais ficam em `.data`; strings e constantes `double`, em `.rodata`, sempre com acesso relativo a `%rip`.

## Peephole (`peephole.rs`)

Passo final sobre o texto do assembly: remove movimentações que se cancelam, somas com zero e saltos para a linha seguinte.

---

## Processo de Montagem/Linkagem

A integração presente na Interface por Linha de Comando (CLI) suporta o gerenciamento ponta a ponta. Atualmente invocando a via `gcc -x assembler-with-cpp`, ela permite:
- Despejar somente o código fonte literal *assembly* (`--emit=asm`).
- Montar as instruções num módulo e produzir um objeto bruto ELF/COFF (`--emit=obj`).
- Gerar o executável nativo do sistema do usuário, completando o ciclo (`--emit=exe`, padrão da aplicação).
