#include <stdio.h>
#include <stdlib.h>
int main(){int i; for(i=0;i<3;i++) printf("%s ", i%2==0?"par":"impar"); printf("\n"); return 0;}