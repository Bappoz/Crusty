#include <stdio.h>
#include <stdlib.h>
int main(){int i; for(i=0;i<5;i++){switch(i){case 1: continue; case 3: printf("tres "); break; default: printf("%d ",i);}} printf("\n"); return 0;}